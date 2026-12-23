// Copyright (c) 2025 Fabstir
// SPDX-License-Identifier: BUSL-1.1
// Version information for the Fabstir LLM Node

/// Full version string with feature description
pub const VERSION: &str = "v8.83.0-payer-proof-2026-12-23";

/// Semantic version number
pub const VERSION_NUMBER: &str = "8.83.0";

/// Major version number
pub const VERSION_MAJOR: u32 = 8;

/// Minor version number
pub const VERSION_MINOR: u32 = 83;

/// Patch version number
pub const VERSION_PATCH: u32 = 0;

/// Build date
pub const BUILD_DATE: &str = "2026-12-23";

/// Supported features in this version
pub const FEATURES: &[&str] = &[
    // PP1 (payer proof): this build CAN check a payer proof on an ordinary encrypted session init (the depositor's
    // EIP-191 signature over the six-line payer text, a delegate the marketplace records, or the depositor's
    // ERC-1271 account). Whether this host REQUIRES one is the run-time marker payer-proof-required
    // (PAYER_PROOF_REQUIRED=true); clients test that marker, never this name.
    "payer-proof-check",
    // v8.82.0 (TL1): the host says which thinking level a chat uses. /v1/version carries capabilities.thinking:
    // supported, default (the level sending no `thinking` value gives, or null when no value gives it), levels (the
    // values the model tells apart, from disabled, low, medium, high, enabled) and sameAs (each other value and the
    // level it equals), plus `messages` with the same four for tool calling turns where toolCalling is true. Worked
    // out from the node's own renderers, never a table. Also: GLM-4 follows one rule for /think and the think block;
    // a DEFAULT_THINKING_MODE that is not one of the five values is named once at start.
    "thinking-levels",
    // v8.81.0 (RG1): a reloaded card chat keeps its session. When the last connection of a card chat (vault paid, a
    // chat frame passed the encrypted gate, no ltx_generate/train/transcode frame) closes without leaving on purpose,
    // the host waits SESSION_CLOSE_GRACE_SECS (default 900, 0 off, at most 3600) before it settles; a connection that
    // registers for the job meanwhile cancels the wait. Leaving on purpose (plaintext session_end, or a close with
    // code 1000 or no code) settles at once. The encrypted session_init_ack carries settled: true when the host has
    // settled or decided to. capabilities.sessionCloseGraceSecs with the run-time marker session-close-grace.
    // Clients test the run-time marker, never this name.
    "reload-grace",
    // v8.80.0 (CL1): the host's "tokens left" figure. Every chat turn that ran (complete, cut by the deposit,
    // cancelled) ends with deposit_tokens_left at the top of stream_end: the tokens the host will still serve on the
    // session's deposit by its own count (exactly what its gate grants; 0 = the next prompt is refused
    // DEPOSIT_EXHAUSTED), and the encrypted session_init_ack carries it when the host holds a ledger for the session
    // and has not begun to settle it. Absent where the host holds no count. capabilities.sessionDepositLeft with the
    // run-time marker deposit-tokens-left. And POST /v1/session-end: on a request signed by the payment service's
    // session-auth key, the host settles a card session that nothing holds, through its ordinary completion
    // (run-time marker session-end-on-request). Clients test the run-time markers, never this name.
    "host-credits-left-and-dead-chat-end",
    // v8.79.0 (CS1): a summary of a conversation the client holds, written by the host on request. A `messages`
    // request whose encrypted payload carries "history_compaction": {"summary": true} is not answered: the host
    // writes its summary of the conversation with its own instruction, size, temperature and seed, thinking off,
    // and streams it as an ordinary billed reply (at most summary_max_tokens). Offered where the host summarises
    // and offers tool calling (capabilities.conversationSummary in /v1/version, with the run-time marker
    // conversation-summary-v1, never in this list).
    "conversation-summary-request",
    // v8.78.0 (KA1): attachments kept through summarising. On a host that summarises, the documents the user attached
    // (the page's === FILE: === blocks) and the images the host still holds, of messages that left the window, stay
    // in the model's input word for word, in one block after the summary, up to three quarters of the window; past
    // that the oldest go, are named to the model and reported in stream_end.usage. Whether a host does it is
    // capabilities.sessionHistoryKeptDocuments / sessionHistoryKeptImages in /v1/version.
    "session-history-kept-attachments",
    // v8.77.0 (SI1): a session's state belongs to its owner. The conversation the host holds, its images and
    // summary, uploaded documents and the conversation backup's buffer and key are kept under a key the node derives
    // from what it verified (the signed job and the recovered signer; else the connection), never under the
    // client's session id, which is a label only. uploadVectors/searchVectors need a session on the connection
    // (SESSION_AUTH_DENIED otherwise); stream_cancel acts on this connection's sessions only.
    "session-state-owned",
    // v8.76.0 (HA2): the host enforces its own access rule (its NodeRegistry metadata "access"). At a session's
    // first billed turn: a session whose record names another host is refused SESSION_WRONG_HOST (every host); on a
    // private host a session whose depositor is not listed is refused HOST_PRIVATE (card sessions, funded by a
    // configured vault, pass). 403 on REST. The rule is read at most every 30 s.
    "host-access-rule",
    // v8.75.0 (DX1): a token is served only if it can be claimed. The host holds its own count of a session to the
    // session's deposit: a reply is cut at the last token the deposit pays for (stream_end finish_reason "length" and
    // deposit_exhausted: true), and a turn that cannot be paid is refused before any work with DEPOSIT_EXHAUSTED,
    // DEPOSIT_CHECK_FAILED or DEPOSIT_BELOW_MINIMUM (402 / 503 / 402 on REST). The session is not settled by this.
    "deposit-guard",
    // v8.74.0 (CT1): a session is never settled under a reply. When the node decides to settle a session (any
    // reason, the expiry sweep included), it refuses new work at once, then waits for work already running inline
    // on the session (a chat or tool-calling turn, an image generation) to end and be counted, at most
    // SESSION_SETTLE_TURN_WAIT_SECS (900), and only then takes the final proof. The reply runs to its end and is
    // billed; session_settled follows it. Training runs and LTX clips keep their own completion.
    "settles-after-reply",
    // v8.73.0: web search on a regional (UK) host through the in-region provider alone: SEARCH_PROVIDER=mojeek
    // makes Mojeek (own index, own servers in the UK) the ONLY provider, with no fallback and no shared result
    // cache; a uk node starts with web search on only in that configuration and with CONTENT_FETCH_ENABLED=false.
    // /v1/version says capabilities.webSearch and capabilities.webSearchInRegion.
    "web-search-in-region",
    // v8.72.0 (CC1): a cancelled turn bills, stores and reports only the frames that were written to the client
    // (stream_end.tokens_used of a cancelled turn is the billed count); on a tool-calling turn the parsed changes
    // never run ahead of the text sent.
    "cancelled-turn-bills-sent",
    // v8.72.0 (CC1): `client_held_conversation: true` in the encrypted payload of a `prompt` request: the client
    // holds the whole conversation; no stored history is put in front and nothing of the turn is stored.
    "client-held-conversation-mark",
    // v8.71.0 (TC1): every host states capabilities.toolCalling on /v1/version. A host that set
    // LLAMA_TOOL_CALLING=true and whose chat model passed the load check takes `messages` and `tools` in encrypted
    // sessions and adds the marker "tool-calling-v1" to this list at run time (docs/TOOL-CALLING-WIRE-CONTRACT.md).
    "tool-calling-capability",
    // v8.70.0 (Q4): MODEL_CHAT_TEMPLATE=qwen4 renders Qwen4's own prompt layout (a first system turn with the
    // reasoning effort, "<think>" with no newline, a think block on every earlier assistant turn). The node's thinking
    // modes map to its efforts: disabled = off, low = low, medium / enabled / unset = high, high = xhigh. The reasoning
    // opener such a host sends at the front of the first chunk is "<think>" (ChatML hosts: "<think>" and a newline).
    "qwen4-chat-template",
    // v8.70.0 (Q4): llama.cpp v1.1.1 (the first release that loads Qwen4-35B-A3B), through a fork of the Rust binding
    // pinned by commit (llama-cpp-2 0.1.162 = upstream main + their open PR #1202 + the v1.1.1 bump). Every behaviour
    // of the "llama-cpp-0.1.161" marker below still holds.
    "llama-cpp-v1.1.1",
    // v8.70.0 (Q4, D10a): a qwen4 host refuses a conversation that carries tool definitions, tool calls or tool
    // results with TOOL_CALLING_UNAVAILABLE (an error frame, then stream_end with tokens_used 0; 400 on REST);
    // nothing is billed. Hosts with other templates are unchanged.
    "tool-calling-unavailable-code",
    // v8.70.0 (Q4, D9a): message text is cleaned of chat markers AFTER the characters the tokenizer step deletes
    // are taken into account, and nested markers are removed too, on every template. Ordinary text is unchanged.
    "chat-marker-cleaning-hardened",
    // v8.69.0 (NV1): a host that sets LLAMA_MMPROJ_PATH reads chat images with the loaded model's own vision projector:
    // no sidecar, encrypted WebSocket chats only, images not billed, the proof commitment covers their digests, the
    // images stay with their message while it is in the window. Whether a host has it is capabilities.imageInput.
    "native-image-input",
    // v8.69.0 (NV1, D16): /v1/ws sets its message and frame limits explicitly (WS_MAX_MESSAGE_BYTES, default 128 MiB)
    // on every host; before, tungstenite's 16 MiB frame limit closed the connection on about 6 MB of images.
    "ws-message-limit-128mib",
    // v8.68.1: the history_compaction "started" frame carries limit_secs (SESSION_HISTORY_COMPACTION_MAX_SECS), so a
    // client can size its first-token wait from the host's own limit (asked for by the SDK developer, sdk-core 1.39.44).
    "compaction-limit-on-frame",
    // v8.68.0 (HC1): this version can summarise a long chat on the host. With SESSION_HISTORY_COMPACTION=true the
    // oldest messages that no longer fit the model's window are replaced in the model's input by a summary the
    // host writes (not billed), followed by the recent messages word for word. The marker says the node knows the
    // feature; whether a host has it on is capabilities.sessionHistoryCompaction in /v1/version.
    "session-history-compaction",
    // v8.67.12: every unsigned 64-bit client seed is repeatable. Below 0xFFFFFFFF as before; at or above it mixed to
    // 32 bits, never to llama.cpp's "random" value. In 8.67.11 the low 32 bits were kept (found by the SDK review).
    "full-range-seed",
    // v8.67.12: a request with a seed skips session context reuse and is computed from scratch, so the same seed
    // and prompt repeat their reply; a reused cache gives slightly different numbers (seed 1234 three times after
    // one unrelated request: three different replies).
    "seeded-no-reuse",
    // v8.67.11: the think opener (8.67.10) is sent inside the first generated token's frame. In 8.67.10 it went out
    // as a frame of its own, and the server bills one token per streamed frame, so every reply on a host with a
    // thinking level was billed one token it never generated (found by the API check: 40-token limit, 41 billed).
    "think-opener-one-frame",
    // v8.67.11: a client's "seed" (unsigned integer, in the encrypted payload or the outer message) reaches the
    // sampler for repeatable output; REST and the unencrypted request take it too. Before, every path passed none.
    "client-seed",
    // v8.67.10: with a thinking level set (the UK host sets xhigh) a ChatML reply opens inside the think block, as
    // the Qwen3.8 template does; the client still receives "<think>\n" first, exactly as before. Before, the model
    // now and then ended its turn at once (an empty reply, UK host 1 Dec 04:08).
    "chatml-think-opener",
    // v8.67.10: earlier assistant turns of a client-held conversation carry an empty think block when they have
    // none, as the template renders them. The daemon's native prompt now renders byte for byte as the model's own
    // template (test against the GGUF's template rendered with jinja2).
    "client-held-template-exact",
    // v8.67.10: a request with no seed draws a fresh random seed (LLAMA_DEFAULT_SEED). Before, seed 0: the same
    // prompt always gave the same reply, so a retry or Regenerate could not differ.
    "random-seed-by-default",
    // v8.67.9: a prompt that is a whole ChatML conversation (an OpenAI-style client such as the orchestrator's
    // daemon renders every turn itself) is rendered with its roles intact and on its own: no stored history in
    // front of it, not stored, tool results as <tool_response> user turns. Before, it was flattened into one user
    // message after the stored history, so the model saw each turn again on every request in two tool-call formats
    // and drifted between them (OpenCode on the UK host, sessions 1742 and 1744).
    "client-held-conversation",
    // v8.67.9: a request with no max_tokens gets 32,768 (still clamped to the context room), the SDK's own default;
    // 8.67.7/8.67.8 left it bounded only by the context window. null counts as absent, a whole float is read as
    // that number, and an unreadable value gets the old 4,000, never more room.
    "max-tokens-default-32768",
    // v8.67.9: the unencrypted WebSocket request is logged as field names and the prompt's length only; before,
    // the whole request, prompt included, was logged at info.
    "ws-request-log-no-prompt",
    // v8.67.8: max_tokens is optional on the request type itself, so REST /v1/inference and an unencrypted
    // WebSocket prompt without it are served like the encrypted path (8.67.7) instead of failing to deserialise.
    "max-tokens-optional",
    // v8.67.8: a WebSocket inference request that cannot be read (a field missing or of the wrong type) is
    // answered with an INVALID_REQUEST error frame and a stream_end. Before, it was dropped with no reply and the
    // client waited out its own timeout (found by the SDK developer).
    "ws-unreadable-request-error",
    // v8.67.7: an encrypted WebSocket prompt that names no max_tokens has no reply cap of the node's own. The reply
    // may use the context room that remains and ends with finish_reason=length at the wall. Before, the node filled
    // in 4,000, which cut a long reasoning pass or a large tool call part-way (found with OpenCode through the
    // orchestrator's OpenAI daemon, job 1742). A max_tokens the client sends is honoured exactly as before.
    "max-tokens-default-context-room",
    // v8.67.6 UKH1 (plan D24): on EVERY host an encrypted WebSocket chat's prompt is built from all the session's
    // stored history that fits (the D22d window) and the client's transcript is read against the stored conversation
    // (going back cuts the stale turns, an aside is answered on its own). Before, only a host with session context
    // reuse did so; every other host rendered the last 10 stored messages, so a document in the first message left
    // the model's view after five exchanges with nothing said. Context reuse itself still needs its setting.
    "whole-history-every-host",
    // v8.67.6 UKH1 (plan D24): the stream_end usage report carries history_messages_held and history_messages_used,
    // and the encrypted session_init_ack carries history_messages_held, so a client can tell when the model is not
    // seeing the whole chat (a restart, a new session, trimming) and send attached documents again.
    "history-view-counts",
    // v8.67.5 UKH1 U13 (plan D22k): with LLAMA_SESSION_CONTEXT_REUSE on, a prefill takes a rollback snapshot at each
    // of the last three reply starts in the range it decodes, not only the last. Before, any full read (first message,
    // idle drop, thinking change, another chat taking the context, restart) left one snapshot, so an edit of the
    // message just sent paid the full read again, every time. Now a full read leaves the same rollback points as
    // three ordinary turns. With the setting off nothing changes. Nothing changes on the wire.
    "full-read-rollback-points",
    // v8.67.4 UKH1 U11 (plan D23): on EVERY host, with no setting, a settled job's conversation leaves the node's
    // memory at settlement: its session store entries (history, vectors, settings; the id as a number, with or
    // without the SDK's trailing n) and the checkpoint publisher's buffered messages for its session. A sweep each
    // minute collects what a missed notice left and the empty entry an init on a settled session creates. Before, an
    // entry stayed until the process stopped and the store refused new sessions after 1,000. A session whose id
    // names no job is not touched. Nothing changes on the wire: new work on a settled job was already refused.
    "settled-history-release",
    // v8.67.4 UKH1 U11 (plan D22j): /v1/version carries capabilities.sessionContextReuse, true exactly when the
    // loaded engine has LLAMA_SESSION_CONTEXT_REUSE on. A client should not send context-compaction prompts to such a
    // host. With reuse on, a prompt that holds part of the stored conversation but is not its next turn (an aside) is
    // answered on its own and not stored; the stored history is cut only for a transcript of the plain chat shape.
    "session-context-reuse-capability",
    // v8.67.3 UKH1 U10 (plan D22): LLAMA_SESSION_CONTEXT_REUSE=true (unset, empty or false = off = the behaviour
    // before 8.67.3) keeps ONE llama context alive between the turns of one encrypted WebSocket chat session, so a
    // follow-up turn decodes only its new tokens. Owner = connection + session + job + a tag of the session key; any
    // other request drops it first (never two contexts in VRAM). Dropped on WebSocket close, settlement, idle
    // (LLAMA_SESSION_CONTEXT_IDLE_SECS, default 600), model unload and orderly stop. Nothing changes on the wire and
    // billing counters are those of the no-reuse path. With the setting on, the prompt is built from all stored
    // history that fits (a stable window) instead of the last 10 messages, and a client transcript that has gone
    // back (regenerate, edit, branch) cuts the stored history to the point it still holds. On every host: the latest
    // user message is found by walking the stored conversation through the client transcript in order.
    "session-context-reuse",
    // v8.67.2 UKH1 U2c (plan D21): /v1/version carries capabilities.imageInput, true only when a vision path (a VLM
    // sidecar client, VLM_ENDPOINT non-blank) is configured. A host property, not a model property.
    "image-input-capability",
    // v8.67.2: a chat message carrying images is read by the vision path or refused BEFORE inference, nothing billed:
    // IMAGE_INPUT_UNAVAILABLE with no vision path (and always on POST /v1/inference), IMAGE_INPUT_FAILED when any
    // image cannot be read, IMAGE_INPUT_TOO_MANY over MAX_IMAGES_PER_MESSAGE (default 8). Before, a node with no
    // sidecar dropped the images silently.
    "image-input-refused-without-vision",
    // v8.67.1: every session_init_ack (plaintext and encrypted) carries two integers, other_connections (the OTHER live
    // connections holding the job) and work_in_flight (the job's units of work), read from the state the close path
    // reads. 0 and 0 = a close of this connection with no work started on it completes the job.
    "init-ack-connection-count",
    // v8.67.0 UKH1 U1: llama-cpp-2 and llama-cpp-sys-2 =0.1.161 (llama.cpp with LLM_ARCH_QWEN4EXP, Qwen3.8 Flash
    // Next). Tokenizing still parses special tokens and generated special tokens are still rendered, as on 0.1.154.
    "llama-cpp-0.1.161",
    // v8.67.0 UKH1 U2: llama.cpp settings, each unset = the behaviour before 8.67.0. LLAMA_CPU_MOE_LAYERS=N moves the
    // routed experts of layers 0..N-1 to RAM (blk\.(0|..|N-1)\.ffn_(up|down|gate)_(ch|)exps); LLAMA_USE_MMAP=false
    // reads weights into memory; LLAMA_THREADS / LLAMA_THREADS_BATCH; ROPE_SCALING=yarn + YARN_ORIG_CTX;
    // LLAMA_TOP_K builds a top_k sampler before top_p (requests' top_k is not used).
    "llama-cpu-moe-layers",
    "llama-env-tuning",
    "llama-top-k-env",
    // v8.67.0 UKH1 U2b NP2: the proof journal's input/output hashes are keyed commitments,
    // HMAC-SHA256(HKDF-SHA256(session key, info "fabstir-proof-content-v1:" + job id), content); a job without a
    // session key gets a random in-memory key. Never a plain SHA-256 of user content. Guest program unchanged.
    "proof-content-keyed",
    // v8.67.0 UKH1 U3: FABSTIR_REGION (unset/global = today; uk). A uk node refuses to start with web search enabled
    // (unset WEB_SEARCH_ENABLED counts as enabled) or with video configured and no explicit LTX_CHECKS_ALERT_URL.
    "region-guard",
    // (v8.67.0 also removes the unused src/cache prompt cache, which had no production caller.)
    // v8.66.0 NP1 (IMPLEMENTATION-NO-PLAINTEXT.md): no plaintext user content leaves the node. A checkpoint delta is
    // buffered and uploaded only for a session with a recovery key, and always encrypted to it; a session without a
    // key uploads no delta and no index entry and its proof goes ahead with an empty deltaCID. Clients should refuse
    // a plaintext delta from a host that lists this marker.
    "checkpoint-deltas-encrypted-only",
    // v8.66.0 NP1.2: web search is opt-in. Only an explicit `web_search: true` searches, on every path (REST and
    // WebSocket, encrypted and plaintext); an absent field no longer triggers detection from the prompt.
    "web-search-opt-in",
    // (v8.66.0 NP1.3 has no marker: POST /v1/transcode and GET /v1/transcode/:task_id are removed and now 404;
    // GET /v1/transcode/capacity stays.)
    // v8.65.4: an input that is byte-identical (SHA-256 of the whole file) to a result this host delivered after its
    // own checks (the result check passed, or the VFX Passes or Cut-out exemption applied) is not sent to the
    // classifier again, in `enforce` only, and counts as a passed input (so a chained Cut-out part, whose previous
    // part is the earlier matte, keeps the result-check skip). The record (LTX_CLEARED_RESULTS_FILE, default
    // cleared-results.json in the evidence directory) holds hashes only, for 7 days, at most 4096, written
    // atomically; a missing or damaged file means everything is checked. Log: `stage=c3 verdict=CLEARED_OWN_RESULT`.
    "ltx-own-result-inputs-cleared",
    // v8.65.3: a Cut-out (Alpha) job (`ltx-alpha-hdr`, `ltx-alpha-chain-hdr`) whose prompt is exactly empty, in
    // `enforce`, with every input checked and passed in this job, has no result check: its matte is made from footage
    // that has already been checked (session 1612: a matte falsely refused after a 12 minute render). One log line per
    // job: `ltx-check ... stage=c5 verdict=SKIPPED_FIXED_GRAPH template=... reason="empty prompt, inputs checked"`.
    // A Cut-out job given a prompt, and every other template, keeps its result check.
    "ltx-cutout-result-check-skipped",
    // v8.65.2: a client's explicit `web_search: false` is final. The field is now optional: `true` searches, `false`
    // never searches whatever the prompt says, and only an ABSENT field leaves the streaming path free to detect
    // search intent from the prompt. Before this an explicit `false` could not be told from "not stated", so a
    // prompt containing "latest", "today", "now" and the like was sent to the search provider regardless.
    "web-search-explicit-no",
    // v8.65.1: a VFX Passes job (the relight route) has no result check: its outputs are technical passes computed
    // from the input clip, which the same job's input check has already passed (D5). One log line per job:
    // `ltx-check ... stage=c5 verdict=SKIPPED_TECHNICAL`. Every other route keeps its result check.
    "ltx-passes-result-check-skipped",
    // v8.65.0 content checks on the video path (IMPLEMENTATION-CONTENT-CHECKS-LTX.md): the prompt, every input and
    // the result are checked by the host's moderation service before anything is marked, uploaded or billed; a
    // refused job bills nothing (CONTENT_REFUSED), a check that cannot run refuses too (CHECK_UNAVAILABLE). Mode
    // LTX_CONTENT_CHECKS=off|shadow|enforce, reported on /v1/version. Each job's renderer files are deleted at
    // job end where the renderer's folders are mounted. Bundle 50 required (no Gemma adapter in the prompt step).
    "ltx-content-checks",
    "ltx-content-refused-code",
    "ltx-check-unavailable-code",
    "ltx-job-files-deleted",
    "ltx-bundle-50",
    // v8.65.0: an allow-list entry may carry `frameTiers` (at most N frames above a pixel count), enforced before
    // accept; the node deletes encrypted results from the storage portal after LTX_RESULT_RETENTION_DAYS (default 30);
    // no log line carries prompt, search or image text.
    "ltx-frame-tiers",
    "ltx-result-retention",
    "content-free-logs",
    // v8.64.0 AI provenance (IMPLEMENTATION-AI-PROVENANCE.md AP2): every LTX output is marked before upload: a signed
    // C2PA manifest from the provenance signer (the node never holds the key), the MPEG-7 fingerprint of every
    // picture output registered with it (pinned ffmpeg), EXR frames with a header record + a signed sequence
    // manifest; ComfyUI graph leak guard; fail closed before billing; LTX disabled unless provenance is ready.
    "ai-provenance-c2pa",
    "ai-provenance-fingerprint",
    // v8.63.1: POST /v1/inference on a settled session answers HTTP 409 {code: SESSION_SETTLED}; the settled gates check
    // the job the inference core bills (job_id, else session id); vector refusals echo requestId; searchRequest refused.
    "session-settled-rest",
    // v8.63.0: when the node decides to settle a session (any path), every open connection on it gets one plaintext
    // {type: "session_settled", session_id, job_id, reason}; new work on it is refused with SESSION_SETTLED. An init is
    // not refused (the notice follows it), nor are transcode_result and the cancels.
    "session-settled-notice",
    // v8.62.4: a transcode proves in steps once the sidecar reports its duration (5783b1a), 0.0 meaning unknown; a proof
    // catches up each half window even while progress holds; a failed poll fails the run after a grace period, not 3 polls.
    "transcode-proof-catch-up",
    // v8.62.5: a preview format (trim_percent) counts only its share in the running estimate.
    "transcode-preview-estimate",
    // v8.62.6: the final claim waits as long as the rate needs, with no 3,600 s ceiling (sdk-core 1.39.17 lifts
    // SOURCE_TOO_LONG on this marker); software AV1 and H.265 encoders bill at their codec factor.
    "transcode-final-wait-uncapped",
    // v8.62.7: each format is billed by its output's own measured length (encodedDuration, transcoder e0c789d).
    "transcode-per-output-bill",
    "transcode-poll-grace",
    // v8.62.3: every chat streaming write is bounded (CHAT_WS_WRITE_TIMEOUT_SECS, default 90 s); a client
    // that stops reading mid-stream stops generation and its connection is closed and settled.
    "chat-ws-write-bound",
    // v8.62.2: the final claim of a session transcode is batched (one proof once the rate covers what is
    // owed, never more than half a proof window apart) and its wait scales with what is owed; the sidecar's
    // GetTranscoded status_code ends a failed job at once; SESSION_NOT_BILLABLE at the final claim.
    "transcode-final-claim-batched",
    "transcode-sidecar-failed-status",
    // v8.62.1: a session transcode at progress 100 waits for the sidecar to list its outputs
    // (TRANSCODE_OUTPUT_WAIT_SECS, default 120 s, capped inside the proof window) instead of 5 polls,
    // and fails as OUTPUTS_NOT_READY rather than holding as MODERATION_UNAVAILABLE; a sourceCid
    // without its storage network (s5://...) is refused before the sidecar (host2, sessions 1459-1462).
    "transcode-outputs-wait",
    "transcode-source-cid-network-check",
    // v8.62.0 SCI-C (IMPLEMENTATION-SESSION-COMPLETION-INTEGRITY D15-D21): completion belongs to the
    // job (D15), per-connection session keys (D18), a liveness rule on every socket loop (D16), an
    // expiry sweeper (D17), transcodes gated, billed in steps and released only once paid (D20), and
    // a dropped transcode finishes, bills and keeps its result for a `transcode_result` fetch (D19).
    // One marker for all of them (D21): the SDK keys on this string.
    "session-job-completion",
    // v8.60.7 K4: a template may carry a FIXED prompt stored pre-encoded (`fixedPrompt` in the allow-list; the job must send
    // exactly that text, no `Prompt` handle needed; the stored files are checked in ComfyUI before accept), and a chained
    // part's "Previous part" loader reads only the previous part's last 17 frames.
    "ltx-fixed-prompt",
    "ltx-stored-encoding-check",
    "ltx-chained-parts",
    // v8.60.6: the LTX ComfyUI is emptied (/free) before a job whose template differs from the last one, so a resident
    // model of another mode can no longer run the next job out of GPU memory (a 4K Refine after Slow Motion, 2026-10-18).
    "ltx-free-on-template-change",
    // v8.60.5 SM1: Slow Motion — an LTX job `speed` ([0.025, 1.0], patched onto a template's `Speed` handle; refused
    // pre-accept when the job and the graph disagree on having one) and an optional `Frames` handle (an image-to-video
    // template sized in exact frames on LTX's 8k+1 grid).
    "ltx-speed-field",
    "ltx-frames-handle",
    // v8.60.4 CL1: resolution rule `div64-uhd` (output up to 3840x2176 on the /64 grid: Refine Details at 4K, Lightricks'
    // TiledFusion Upscale recipe) and a per-template `maxTokens` (published, checked with the other template rules) that
    // holds a template's length at large sizes.
    "div64-uhd-rule",
    "template-max-tokens",
    // v8.60.3 SC1: a per-template `minFrames` in the allow-list (published in the bundle, checked with the other template
    // rules), so the global frames floor can drop for the LTX 2.5 restoration modes while every other mode keeps 121.
    "template-min-frames",
    // v8.60.2 the job strength on a template with a reference guide (Restore (LTX 2.5) with reference) weights the
    // REFERENCE only: patched onto the guide titled "Reference guide (frame -1)", never the shot's own guide.
    "reference-strength",
    // v8.60.1 LTX 2.5 tiled-fusion templates: the job seed is also stamped on LTXVTiledFusionSampler (Refine Details,
    // Restore 2.5 carry no RandomNoise) and the `refine-hd` resolution rule (output at most 1536x1024, /64 grid).
    "tiled-fusion-seed",
    "refine-hd-rule",
    // v8.60.0 VFX Passes (VP1): a second sidecar family — NVIDIA Cosmos DiffusionRenderer inverse passes behind the
    // same ComfyUI-shaped transport (RELIGHT_URL) — with three bundle-v27 templates cosmos-passes-{key,std,full}
    // (model ids keccak("NVIDIA/Cosmos-DiffusionRenderer/" + id)), GPU admission by free VRAM and pinned weights
    // (D8/D11), a whole-job deadline and a session re-read before delivery (D3/D18).
    "vfx-passes",
    "relight-sidecar",
    "relight-vram-admission",
    "relight-session-reread",
    // v8.59.1 NM1 D24/D25: a session the node's RPC has not seen yet is waited for (a 15 s budget), not
    // judged — D20's gate no longer refuses a just-opened session as "no model id"; and the FC1.6
    // vault gate never caches or accepts a zero (not-yet-visible) depositor.
    "ltx-session-visibility-wait",
    "fc16-zero-depositor-guard",
    // v8.59.0 NM1: LTX 2.5 in the ComfyUI sidecar (bundle v26) with two new modes — Alpha Gen
    // (`ltx-alpha-hdr`: matte EXR, `matte-linear`) and Layout to Render (`ltx-layout-hdr`, mp4 only) —
    // sized in FRAMES on LTX's 8k+1 grid at 24/25 fps (D21); exact control length where the grid can
    // deliver every billed frame (D3); the session's model must be the template's (D20); one delivery
    // filter shared with the live test (D22); a control clip whose audio cannot pass through has its
    // pass-through removed instead of failing on ComfyUI 0.38 (D23).
    "ltx25-alpha-gen",
    "ltx25-layout-to-render",
    "ltx-frame-grid",
    "ltx-exact-control",
    "ltx-session-model-gate",
    "ltx-silent-audio-drop",
    // v8.58.0 Phase 5: the broker decides the GPU's DevTools state from SIGNED
    // evidence (the per-GPU EAT pair `secboot` + `dbgstat`) instead of
    // recording it as node-asserted; its release gate refuses a real DEK to a
    // GPU whose claims leave DevTools open whatever the policy asked for.
    "kbs-devtools-signed",
    // v8.57.0 Phase 5 P5.5 streaming load: the encrypted container is streamed
    // to a ciphertext cache on the CVM's disk (never held in RAM; a restart
    // does not re-download; its header is judged before any broker traffic)
    // and stream-decrypted with a SHA-256 tee (peak heap = two chunks); the
    // plaintext has a second home, the dstack-encrypted data disk
    // (TEE_DECRYPT_ON_DISK), for a model larger than the CVM's RAM.
    "tee-streaming-container",
    "tee-disk-plaintext",
    // v8.56.0 Phase 5 P4.5 node-side bundle: the node asks the key broker's
    // /info before downloading a container (a broker left in a test evidence
    // mode is refused before tens of GB, not after), accepts a test-keyring
    // release only for a `t5t:`-prefixed TEE_MODEL_ID and a real one only for
    // the rest (the on-chain witness carries the label by construction), and
    // the measured in-guest collector refuses a DevTools-mode GPU.
    "tee-kbs-info-preflight",
    "tee-t5t-witness-rule",
    "gpu-devtools-refusal",
    // v8.55.0 Phase 5 attested load path (Phala Cloud, Intel TDX + NVIDIA H200):
    // HOST_TEE_ENABLED=true means the model comes from an attested decrypt or
    // the node does not start; dstack quote + nvtrust GPU evidence, private-root
    // pinned HTTPS key broker, Policy schema 2, unlink-never-overwrite plaintext
    // lifecycle with a stop watchdog on its own thread.
    "tee-attested-load",
    "tee-policy-schema-2",
    "tee-kbs-https-pinned-root",
    "tee-dstack-quote",
    "tee-nvtrust-gpu-evidence",
    "stop-watchdog",
    // v8.51.0 pre-escrow training advert + the pinned tokenizer it serves.
    "training-advert",
    // v8.46.1 context-window clamp on the generation budget.
    "context-window-clamp",
    // v8.46.0 Qwen3.8-27B support: llama-cpp-2 0.1.146 -> 0.1.154. The 0.1.146
    // llama.cpp has no nextn/MTP handling in its qwen35 path, so a Qwen3.8 GGUF
    // (block_count 65 = 64 trunk + 1 MTP block, plus blk.64.nextn.* tensors)
    // fails to load outright. 0.1.154's qwen35 loader splits n_layer from
    // n_layer_all and consumes the MTP block. Qwen3.6 is unaffected.
    "qwen38-27b",
    "llama-cpp-2-0-1-154",
    "qwen35-nextn-mtp-block",
    // v8.46.0 Qwen reasoning-effort control on the ChatML path. Qwen3.8's own
    // template defaults to reasoning_effort=xhigh; we format ChatML ourselves so
    // the model otherwise gets no instruction and falls back to long thinking,
    // which a per-token-billed host pays for on every reply.
    "chatml-reasoning-effort",
    "qwen-thinking-control",
    // v8.45.0 mode 13 "Convert to HDR (EXR)" (EXECUTION-MODE13-HDR.md): the
    // ltx-sdr2hdr-hdr template (HDR IC-LoRA + LTXVHDRDecodePostprocess, plain
    // VAEDecode LAW, exposure 7.1 = the proven look, internal writer OFF,
    // preview = tonemapped slot 0, exr_output = hdr_linear slot 1 unencoded);
    // colour_encoding "scene-linear-rec709" for this template; allowlist v23.
    "ltx-sdr2hdr",
    // v8.44.0 deep-conform input (EXECUTION-DEEP-CONFORM.md): jobs may carry
    // `inputWire` ("exrseq-display"/"exrseq-linear") with videos[0] a flat tar
    // of 16-bit EXR frames — the control clip without 8-bit quantisation or
    // 4:2:0 chroma subsampling. The patcher swaps the pinned VHS_LoadVideo for
    // the float sequence reader (in-place, censused, fail-closed); bounds gain
    // deepVideoMaxBytes (allowlist v22); frame count must equal billed EXACTLY.
    "ltx-deep-conform-input",
    // v8.42.0 WP-N1+WP-N2 moderation drop: operator-loadable hash lists
    // (MODERATION_LIST_FILE / MODERATION_OWNHASH_FILE /
    // MODERATION_PDQ_MAX_DISTANCE, loaded once at startup into a genuine
    // Loaded snapshot serving both the frames and asset moderation paths;
    // broken files degrade fail-closed with /health + metrics + boot-log
    // visibility; #!allow-empty exclusive directive); the moderation
    // {verdict, reason} field on transcode_complete; hold codes
    // CONTENT_BLOCKED/CONTENT_FLAGGED/MODERATION_UNAVAILABLE in the public
    // guide; match sentinel renamed to the list-neutral "hash-list-match";
    // per-hit provenance logging; named 20 MB moderation body limit as the
    // PART-A §3.2 batching counterpart (blocked-is-sticky across batches).
    "moderation-operator-lists",
    "moderation-verdict-on-complete",
    "moderation-hold-codes",
    "hash-list-match-sentinel",
    "moderation-degraded-health",
    "moderation-batched-frames",
    // v8.39.1 LTX panic safety: a panic inside the generation core used to
    // unwind straight out of the spawned task, skipping the single-exit
    // cleanup — the clip's pending proof was never forfeited, pending_count
    // stayed at 1 forever, and the later WS-disconnect path then took
    // defer_completion() (true) and returned WITHOUT calling
    // completeSessionJob, stranding the session escrow until the user paid an
    // on-chain triggerSessionTimeout reclaim. The core now runs under
    // catch_unwind: a caught panic emits a terminal GENERATION_FAILED frame
    // and falls through to the same single-exit cleanup as every other exit.
    // PANIC ONLY — SIGKILL, OOM-kill, SIGTERM (docker stop) and container
    // restarts lose LtxTracker's in-memory state and strand the same escrow;
    // closing those is separate, larger work. No wire, template, bundle,
    // commitment or attestation change.
    // v8.39.3 honest settlement logs: the LLM token tracker is legitimately
    // absent for LTX sessions (they claim tokens via submitProofOfWork), so its
    // absence is no longer logged as an ERROR claiming payment may be affected.
    "ltx-tracker-log-honesty",
    // v8.50.0 transcode billing actually bills. The handler computed units,
    // recorded them in an in-memory tracker, reported them in the completion
    // message, and never handed them to the checkpoint manager — so every
    // transcode on every host settled at zero with the deposit refunded in full
    // while telling the client it had been charged. track_tokens now runs below
    // the zero-output and moderation guards; a billing failure is loud but never
    // fails a transcode whose outputs are already published.
    // COORDINATED RELEASE: turning this on breaks deposits sized when transcodes
    // were free. Confirm downstream sizing before deploying.
    "transcode-billing-on-chain",
    // v8.49.0 FC1.6 accepts a SET of authorisation signers.
    // FIAT_BACKEND_AUTH_ADDRESS is comma-separated: every platform funding
    // sessions on this node signs with its OWN key, and no platform should ever
    // hold another's — which one signer forced, since the only way for a second
    // platform to have its sessions gated was to be handed our key. A single
    // value is a set of one, so existing deployments are unchanged.
    "fc1-multi-signer-auth",
    // v8.48.0 FC1.6 client-address recovery FIXED. The node recovered the client
    // address from the session-init signature over sha256(ciphertext) — a message
    // no client ever signs. @fabstir/sdk-core signs
    // sha256("E2EEv1|"|ephPub|"|"|recipientPub|"|"|salt|"|"|nonce|"|"|info[|"|"|aad])
    // with the client's STATIC key. Recovery over the wrong message does not
    // fail; it returns a well-formed address that differs on every ciphertext,
    // so a vault-paid session could never match its authorisation. Invisible
    // until now because the only consumer is the vault gate, which is skipped
    // unless FIAT_VAULT_ADDRESSES is set. Also: salt/info are now read from the
    // wire (SDK defaults when absent), and session-auth GRANTS are logged, not
    // only denials — without that, "did the authorisation arrive?" could not be
    // answered from this node's log at all.
    "e2ee-sig-recovery-fix",
    "session-auth-grant-logging",
    // v8.47.0 vault-session hardening (FC1.6):
    //  - plaintext `session_init` REFUSES a vault-paid job. That path carries no
    //    authenticated client identity, so checking a claimed address there
    //    would be theatre; vault money requires an encrypted session. Crypto-
    //    native sessions and un-configured nodes are unaffected.
    //  - the depositor read behind the gate now retries (3 attempts, 250ms unit
    //    backoff) and caches per jobId. The gate denies when the depositor
    //    cannot be read, which previously made every session init hostage to a
    //    public RPC answering first time; a depositor is fixed at creation, so
    //    a cache hit can never be stale. Genuine failures still deny.
    "fc1-plaintext-vault-refusal",
    "fc1-depositor-read-resilience",
    // v8.39.2 OQ-L24: all LTX WebSocket writes bounded (see BREAKING_CHANGES).
    "ltx-ws-write-bound",
    "oq-l24-wedged-client",
    "ltx-panic-safety",
    "ltx-panic-forfeits-pending-proof",
    // v8.39.0 FC1.6 vault-session auth: POST /v1/session-auth accepts a backend-
    // signed FC1-SESSION-AUTH digest (keccak256("FC1-SESSION-AUTH:<sessionId>:
    // <clientAddress lowercase>"), no EIP-191 prefix) and pre-authorises ONE
    // client address for a vault-paid session; the WS session gate then admits
    // the on-chain depositor OR that authorised client. Enables browser/helper
    // executors to attach to sessions the fiat vault deposited. Plus GET
    // /v1/health as an alias of /health — the SDK browser build probes
    // /v1/health (discovery + per-prompt host-health), so hosts without the
    // alias read as unreachable to browser clients.
    "fc1-session-auth",
    "vault-delegated-sessions",
    "v1-health-alias",
    // v8.36.1 over-length control clips accepted: the frame-count gate keeps only
    // its LOWER bound (under-length = overbilling risk, still fail-closed); clips
    // longer than the job crop server-side by construction (the trio's
    // frame_load_cap is patched to the billed count; iclora's Video Slice takes
    // the first duration seconds), so a 14.76 s clip is now a valid input to a
    // 14 s job with no client-side re-encode. Clip fps must still match exactly.
    // No wire/template/bundle change.
    // v8.36.0 BL4 video-edit trio (allow-list bundle v7): three pinned templates
    // ltx-outpaint-hdr / ltx-edit-hdr / ltx-restore-hdr on one shared spine
    // (dev-fp8 + distilled-384 + mode IC-LoRA, 8-step ManualSigmas, local Gemma
    // encoder, radiance gamma pair, source-audio passthrough). Outpaint fits and
    // black-letterboxes the control clip to the job's committed w/h (the outpaint
    // LoRA fills pure-black regions); edit/restore centre-crop conform. All three
    // take ONE control video and NO images (inputCommitment v3 with empty
    // imageHashes). The video binder widens to the union of LoadVideo (`file`)
    // and VHS_LoadVideo (`video`), id-ordered, count fail-closed; the billed
    // frame count patches into VHS_LoadVideo.frame_load_cap (loaded == billed by
    // construction; skip/select/force_rate are frozen neutral and golden-tested).
    // Graphs proved free on the host ComfyUI before hash pinning. No wire change.
    "ltx-video-edit",
    // v8.35.1 BL3/U7 hardening: server-side control-video frame-count gate
    // (billed == rendered enforced on the node, not just the helper) + hard-fail
    // on ComfyUI partial-graph node_errors at submit. No wire change.
    // v8.35.0 LTX IC-LoRA union control ("Restyle Clip", allow-list bundle v6):
    // the fourth pinned template `ltx-iclora-hdr` takes ONE reference still +
    // ONE control VIDEO (the first video input across the seam) and generates a
    // styled AV clip whose motion follows the control clip (MoGe depth guide);
    // audio is sampled jointly and ships in the output mp4. Seam: LtxJob gains
    // `videos` (S5 capability CIDs); bundle entries gain videoInputs/
    // videoSemantics and bounds gain videoMaxBytes (128 MiB) / videoFormats
    // (mp4, enforced by ISO-BMFF sniff on the decrypted bytes); inputCommitment
    // v3 appends `bytes32[] videoHashes` (keccak256 of plaintext), selected by
    // videoInputs > 0 (vectors-iclora.json is the cross-language fixture); the
    // patcher's seed handle widens to RandomNoise OR plain KSampler (iclora's
    // validated graph has no RandomNoise) and binds videos[i] to LoadVideo
    // nodes in node-id order, count fail-closed. The three pre-existing
    // templateHashes are byte-unchanged in bundle v6.
    "ltx-iclora",
    // v8.34.0 LTX user-selectable clip duration + fps correction (allow-list
    // bundle v5). Clients pick 5..=15 s at the LTX 2.3 native rates [24,25,48,50]
    // (the bundle previously advertised a never-supported 30 and omitted 48/50);
    // frames = fps·secs + 1, bounds.frames widened to {121,751}. The patcher
    // drives the pinned graphs' existing `Duration` PrimitiveInt (× Frame Rate + 1
    // → EmptyLTXVLatentVideo.length), so rendered length == billed frames by
    // construction; NO template file edited (zero templateHash movement). The new
    // validate_duration enforces exact whole seconds in range; the patcher fails
    // closed on fps==0 / frames==0.
    "ltx-duration",
    // v8.33.0 allow-list bundle v4: the full LTX 2.3 resolution ladder up to 4K
    // (landscape 768×512…3840×2160, portrait mirrors, 1024×1024 square) and a
    // 32 MiB input-image cap for 4K stills. Bundle-only change: bundleHash and
    // allowListVersion move; NO template/commitment/wire change. NOTE: a 4K
    // 121-frame clip is ~1,003,623 tokens ≈ $0.91 gross at price 904 — the SDK
    // must size deposits from ltxTokens(job), the $0.50 floor cannot cover it.
    "ltx-resolution-ladder-4k",
    // v8.32.0 LTX M1 economics: one submitProofOfWork per clip (5-param v8.14.0
    // form, host-wallet auth) through a ProofSubmit seam on CheckpointManager —
    // success strictly gated on a confirmed status-1 receipt. tokensClaimed ==
    // wire billing.tokens (§B). Disconnect-race machine on LtxTracker (pending
    // COUNT + deferred completion + dispute-window wait); mid-render disconnect
    // deterministically abandons (interrupt, forfeit, settle at 0).
    "ltx-payout",
    "ltx-proof-submit",
    "ltx-deferred-settlement",
    // v8.32.1 post-implementation review hardening: atomic accept gate
    // (mark_proof_pending rejects while a completeSessionJob is in flight —
    // the completing latch, self-expiring), take-at-wake deferral (peek →
    // dispute-window sleep → atomic take), post-render disconnect gates on the
    // stage sends (never bill a clip whose ltx_complete provably cannot land),
    // bounded recomputing "Too many" retry (3 attempts — lastProofTime moves
    // when sibling clips land), VRAM permit released before settlement sleeps.
    "ltx-payout-race-hardening",
    // v8.31.2 LTX real-template text-to-video (patch on the M0 sidecar): patch by the
    // template's own node names, accept a video output, advisory frame count, and pull
    // rendered files over ComfyUI's /view HTTP endpoint (no shared output volume).
    "ltx-real-template-t2v",
    "ltx-video-output",
    "ltx-http-view-fetch",
    // v8.31.3: DISABLE_LLM runs the node sidecar-only (no LLM GGUF load).
    "disable-llm-sidecar-only",
    // v8.31.4: publish the LTX allow-list bundle to S5 at startup, log the bundleCID.
    "ltx-bundle-s5-publish",
    // v8.31.5 LTX image-to-video (M1a): image-conditioned templates. Fetch the input
    // image from the S5 portal by capability CID (blake3-gated), decrypt, hash, upload
    // to ComfyUI, patch the LoadImage node(s), and bind imageHashes into a v2
    // inputCommitment. t2v stays byte-identical (empty imageHashes ⇒ M0 seven-field).
    "ltx-i2v",
    "ltx-s5-blob-fetch",
    "inputcommitment-v2",
    // v8.31.6: portal blob-download CID now uses the BlobIdentifier blake3 multihash
    // 0x1e (was 0x1f), matching s5.js BlobIdentifier(hash,0).toBase58() — fixes the
    // i2v input-image portal fetch 404.
    "ltx-i2v-blobcid-fix",
    // v8.31.7: input-image blob is fetched through the local S5 bridge's
    // downloadByCID (P2P) via ENHANCED_S5_URL, not a raw portal HTTP GET (which is
    // not a supported transport). Bridge must peer with the client's portal.
    "ltx-i2v-bridge-fetch",
    // v8.31.8 LTX first-last-frame to video (flf2v): two input images
    // (firstFrame/lastFrame) in a v3 bundle; patcher drives a CLIPTextEncode
    // positive prompt (.text) in addition to PrimitiveStringMultiline (.value).
    "ltx-flf2v",
    // v8.31.0 LTX 2.3 generation sidecar (M0)
    "ltx-video-sidecar",
    "comfyui-generation",
    "hdr-exr-output",
    "keyless-attestation",
    "megapixel-frame-billing",
    "fixed-field-commitments",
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
    "price-precision-1000",
    "uups-upgradeable",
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
    "configurable-batch-size",
    "llama-batch-size-env",
    "async-checkpoints",
    "non-blocking-proof-submission",
    "harmony-chat-template",
    "gpt-oss-20b-support",
    "utf8-content-sanitization",
    "strip-chat-markers",
    "null-byte-sanitization",
    "cpu-ocr",
    "paddleocr-onnx",
    "cpu-vision",
    "florence-2-onnx",
    "image-to-text",
    "image-description",
    "vision-20mb-body-limit",
    // Web search (v8.7.0+)
    "host-side-web-search",
    "brave-search-api",
    "duckduckgo-fallback",
    "bing-search-api",
    "search-caching",
    "search-rate-limiting",
    "inference-web-search",
    // Web search streaming (v8.7.5+)
    "streaming-web-search",
    "websocket-web-search",
    // Auto-detect search intent (v8.7.8+)
    // SDK web_search field support (v8.7.9+)
    "sdk-web-search-field",
    // System prompt web search instructions (v8.7.10+)
    "web-search-system-prompt",
    // Search query extraction fix (v8.7.11+)
    "search-query-harmony-cleanup",
    // Improved search prompt (v8.7.12+)
    "search-prompt-v2",
    // Content fetching (v8.8.0+)
    "content-fetching",
    "html-extraction",
    "page-content-cache",
    "parallel-fetch",
    // Security audit proof signing (v8.9.0+)
    "proof-signing",
    "security-audit-compliance",
    "ecdsa-proof-signatures",
    "65-byte-signatures",
    // EIP-191 personal_sign (v8.9.1+)
    "eip191-personal-sign",
    // Content hash binding for proofs (v8.10.0+)
    "content-hash-binding",
    "real-prompt-hash",
    "real-response-hash",
    "proof-witness-content",
    "streaming-response-accumulation",
    // Checkpoint publishing for conversation recovery (v8.11.0+)
    "checkpoint-publishing",
    "conversation-recovery",
    "sdk-checkpoint-recovery",
    "s5-checkpoint-storage",
    "eip191-checkpoint-signatures",
    "sorted-json-keys",
    "session-resumption",
    "ttl-cleanup-policy",
    // HTTP checkpoint endpoint (v8.11.1+)
    "http-checkpoint-endpoint",
    "checkpoint-index-api",
    // Encrypted checkpoint deltas (v8.12.0+)
    "encrypted-checkpoint-deltas",
    "checkpoint-encryption",
    "ecdh-checkpoint-keys",
    "xchacha20-checkpoint-encryption",
    "recovery-public-key",
    "forward-secrecy-checkpoints",
    "ephemeral-keypairs",
    "harmony-message-parsing",
    "clean-checkpoint-messages",
    // Crypto params fix (v8.12.2)
    "sdk-compatible-ecdh",
    "sha256-shared-secret",
    // deltaCID on-chain support (v8.12.4)
    "delta-cid-on-chain",
    "checkpoint-blockchain-events",
    "decentralized-checkpoint-recovery",
    // S5 portal migration (v8.12.5)
    "platformless-ai-s5-portal",
    "sia-decentralized-storage",
    // Settlement race condition fix (v8.12.6)
    "settlement-wait-loop",
    "proof-submission-cache",
    "s5-propagation-delay-handling",
    "submission-started-tracking",
    // AUDIT pre-report remediation (v8.13.0)
    "audit-f4-compliance",
    "model-id-signature",
    "cross-model-replay-protection",
    "session-model-query",
    "audit-remediation",
    // Model validation (v8.14.0)
    "model-validation",
    "dynamic-model-discovery",
    "sha256-model-verification",
    "host-authorization-cache",
    "startup-model-validation",
    "contract-model-queries",
    // Model-agnostic inference (v8.15.0)
    "glm4-chat-template",
    "configurable-stop-tokens",
    "min-p-sampling",
    "model-agnostic-inference",
    "per-template-stop-tokens",
    "probabilistic-sampling",
    // KV cache quantization (v8.15.1)
    "kv-cache-quantization",
    // Repeat penalty window fix (v8.15.2)
    "repeat-penalty-window-256",
    // VLM vision sidecar (v8.15.3)
    "vlm-vision-sidecar",
    "vlm-ocr",
    "vlm-image-description",
    "vlm-onnx-fallback",
    "openai-compatible-vlm",
    // WebSocket vision pre-processing (v8.15.4)
    "websocket-vision-preprocessing",
    "vlm-dual-ocr-describe",
    "vision-prompt-augmentation",
    // Session re-init fix (v8.15.5)
    "session-reinit-fix",
    // Image generation (v8.16.0)
    "image-generation",
    "diffusion-sidecar",
    "sglang-diffusion",
    "flux-klein-4b",
    "prompt-safety-classifier",
    "output-safety-classifier",
    "image-rate-limiter",
    "image-generation-billing",
    "image-content-hashes",
    "image-proof-extension",
    "websocket-image-generation",
    "http-image-generation",
    // Auto-route image intent (v8.16.1)
    "auto-image-routing",
    // Thinking/reasoning mode (v8.17.0)
    "thinking-mode",
    "per-request-thinking",
    "default-thinking-mode-env",
    // Thinking injection bugfix (v8.17.1)
    "thinking-post-processing",
    // Thinking "Off" conciseness directive (v8.17.2)
    "thinking-off-conciseness",
    // GLM-4 default thinking + off skip injection (v8.17.3)
    "glm4-default-thinking",
    // New JobMarketplace proxy (v8.17.4)
    "new-jobmarketplace-proxy",
    // Dispute window fix (v8.17.5)
    "dispute-window-fix",
    "contract-dispute-window-query",
    "dispute-window-buffer",
    // GLM-4 RAG context-aware system prompt (v8.17.6)
    "glm4-context-aware-system-prompt",
    // setTokenPricing after registration (v8.18.0)
    "set-token-pricing",
    "per-token-erc20-pricing",
    "token-pricing-usdc-env",
    // Stream cancellation (v8.19.0)
    "stream-cancel",
    "cancel-flag-inference",
    "tokio-select-streaming",
    "stream-end-reason",
    "stream-end-tokens-used",
    // True token-by-token streaming (v8.19.1)
    "true-streaming",
    "spawn-blocking-inference",
    // Per-model token pricing (v8.20.0)
    "model-token-pricing",
    "set-model-token-pricing",
    "clear-model-token-pricing",
    "per-model-per-token-pricing",
    // Content fetch PDF fix (v8.20.1)
    "binary-url-detection",
    "content-type-filtering",
    "safe-string-truncation",
    // Context usage reporting (v8.21.0)
    "context-usage-reporting",
    "finish-reason-length",
    "token-limit-exceeded",
    "stream-end-usage",
    // Think-tag passthrough (v8.21.1)
    "think-tag-passthrough",
    // Think-tag normalize (v8.21.2)
    "think-tag-normalize",
    // Configurable penalties (v8.21.3)
    "configurable-penalties",
    "repeat-penalty-env",
    "frequency-penalty-env",
    "presence-penalty-env",
    // Sampler chain persistence (v8.21.5)
    "sampler-chain-persistence",
    // GLM-4 system prompt fix (v8.22.0)
    "glm4-system-prompt-fix",
    // Sampler reset after thinking (v8.22.1)
    "sampler-reset-after-think",
    // Fix </thought> detection for sampler reset (v8.22.2)
    "sampler-reset-thought-tag",
    // GLM-4 <|endoftext|> stop token to match Ollama (v8.22.3)
    "glm4-endoftext-stop",
    // Encrypted multi-turn conversation context (v8.22.5)
    "encrypted-multi-turn-context",
    "session-conversation-history",
    "extract-latest-user-message",
    // UTF-8 byte buffering (v8.23.0)
    "utf8-byte-buffering",
    "token-to-bytes",
    "max-consecutive-invalid-check",
    // Sequential transaction queue (v8.24.0)
    "tx-queue",
    "nonce-collision-prevention",
    "per-chain-fifo-queue",
    // Transcoder sidecar (v8.25.0)
    "transcoder-sidecar",
    "video-audio-transcoding",
    "transcoder-rest-client",
    "transcoder-jwt-auth",
    "transcoder-billing",
    "transcoder-rate-limiter",
    "websocket-transcode-handler",
    "transcode-progress-streaming",
    "docker-transcoder-sidecar",
    // Transcoding trustless verification (v8.26.0)
    "transcoding-quality-metrics",
    "transcoding-gop-proofs",
    "transcoding-merkle-tree",
    "transcoding-proof-checkpoints",
    "transcoding-job-validation",
    // Proof pipeline wired (v8.26.1)
    "proof-pipeline-wired",
    // Encrypted transcode source (v8.26.2)
    "encrypted-transcode-source",
    // Trim percent passthrough (v8.26.3)
    "trim-percent-passthrough",
    // Transcode capacity reporting & admission control (v8.26.4)
    "transcode-capacity",
    // Sidecar-based capacity tracking (v8.27.0)
    "sidecar-capacity",
    // Checkpoint lock contention fix (v8.27.1)
    "checkpoint-lock-split",
    // Default real proofs (v8.27.2)
    "default-real-proofs",
    // HLS pass-through (v8.28.0)
    "hls-passthrough",
    "hls-adaptive-bitrate",
    "preview-percent",
    "per-segment-encryption",
    // Qwen3.6-35B-A3B support (v8.29.0)
    "qwen35moe-architecture",
    "qwen36-35b-a3b",
    "llama-cpp-2-0-1-146",
    "cuda-13-runtime",
    "nccl-cumem-disable-wsl2",
    // TEE / confidential inference — mock backend, Phase 1-4 (v8.30.0)
    "tee-confidential-inference",
    "tee-attestation-mock",
    "encrypted-model-at-rest",
    "attested-dek-release",
    "tmpfs-weight-decrypt",
    "verify-then-load",
    "model-hash-binding",
    "policy-signer-binding",
    "tee-capability",
];

/// Supported chain IDs
pub const SUPPORTED_CHAINS: &[u64] = &[
    84532, // Base Sepolia
    5611,  // opBNB Testnet
];

/// Breaking changes from previous version
pub const BREAKING_CHANGES: &[&str] = &[
    // v8.83.0 - payer proof on ordinary session inits (Dec 2026); off by default, one change on every host
    "v8.83.0: on every host: a plaintext prompt or inference frame whose request member is present but is not a JSON object is refused (INVALID_REQUEST) before any gate or turn; and the job a plaintext request bills is read the way the core reads it (jobId, the alias of job_id, included), so the settled and deposit gates see that job. New setting PAYER_PROOF_REQUIRED (true/1 on; false/0/unset off; anything else refuses the start). Off: nothing else changes and a payerProof member in an init is ignored. On: /v1/version lists the run-time marker payer-proof-required; an encrypted session init for a wallet-paid job (depositor not one of the host's vaults) must carry payerProof in its decrypted plaintext beside jobId (EIP-191 over the six-line text of the session-key contract, naming chain, marketplace, job and the init's signing key; accepted from the depositor's key, a delegate the marketplace records, or the depositor's ERC-1271 account that also refuses a junk signature), checked before the connection takes the job; refused PAYER_PROOF_REFUSED (missing, malformed or not proving the payer) or PAYER_PROOF_CHECK_FAILED (a chain read failed, its bound was spent or the 20 s deadline passed; retry), the connection keeping no job. Card sessions (vault depositor) are unchanged. Also refused with the flag on: a plaintext session_init naming a job, every plaintext prompt or inference frame that would bill a job, and POST /v1/inference naming a job (403). Static feature marker payer-proof-check.",
    // v8.82.0 - a host says which thinking level a chat uses (Dec 2026); additive on the wire, one GLM-4 change
    "v8.82.0: additive on the wire, except on a GLM-4 host (below). /v1/version gains capabilities.thinking {supported, default, levels, sameAs} for prompt turns, with a member messages holding the same four for tool calling turns on a host whose capabilities.toolCalling is true, and the static feature marker thinking-levels. The node works it out by rendering fixed probe chats of its own with no value and each of the five values; values with the same prompt (and, for messages turns, the same template arguments) are the same level. On Qwen4, ChatML, Harmony and the other templates no value a client sends changes meaning. GLM-4 hosts only: one rule now decides both halves of the prompt, thinking on exactly for enabled, low, medium and high (the request's value, else DEFAULT_THINKING_MODE). Before, enabled and any host default wrote /think and then closed the think block: enabled now opens it; a host default of enabled, low, medium or high now turns thinking on for every turn that sends no value (more tokens per turn, as its operator set); a default that is none of the five is off. No GLM-4 model was run for this release: the change is pinned by prompt strings against the 8.81.0 prompts. A DEFAULT_THINKING_MODE that is not one of the five values is named once at start; the node still starts. The first /v1/version after a start logs 🧠 Injecting thinking directive lines for the probes: up to 14 per pass, none on a qwen4 host; a pass repeats, at most three times, only when a render changed while it ran. A real chat's line is 🧠 Thinking mode:.",
    // v8.81.0 - a reloaded card chat keeps its session (Dec 2026); additive on the wire, one change of timing
    "v8.81.0: a card chat (a session paid by a configured vault, with a chat frame and no render, training or transcode frame) whose last connection closes without leaving on purpose is settled SESSION_CLOSE_GRACE_SECS later (default 900 s; 0 restores the old timing), not at the close; an encrypted init on the same job in that time continues the session. A deliberate leave settles at once as before: the plaintext frame {\"type\":\"session_end\"} (no longer counted as work, no answer) or a close with code 1000 or no code. Every other session settles at its last close as before. The encrypted session_init_ack gains settled: true (absent otherwise). /v1/version gains capabilities.sessionCloseGraceSecs and the run-time marker session-close-grace.",
    // v8.79.0 - a summary of a client-held conversation on request (Dec 2026); additive on the wire
    "v8.79.0: additive on the wire (tool-calling contract version 1.2, section 3a). On a host that says capabilities.conversationSummary: true (SESSION_HISTORY_COMPACTION on, tool calling offered for its chat model, a window of 8,192 tokens or more), a `messages` request in an encrypted session whose PAYLOAD carries \"history_compaction\": {\"summary\": true} asks the host to summarise the conversation instead of answering it. The conversation may end with any role; tools and images on it are refused (TOOL_CALLING_INVALID_REQUEST); max_tokens, the sampling fields and seed are not read. The reply is the ordinary stream of a `messages` turn, the summary as message.content, tool_calls [], billed per frame as any reply, at most summary_max_tokens(n_ctx) tokens (2,048 on a 131,072 window). A conversation whose prompt leaves no room for the summary is refused before generation with TOKEN_LIMIT_EXCEEDED, nothing billed. The same object on the outer frame, any other value, or a host that does not offer it: refused by rule 7 as before, nothing billed. Logs carry counts only. Feature marker conversation-summary-request; run-time marker conversation-summary-v1.",
    // v8.78.0 - attachments kept through summarising (Dec 2026); additive on the wire
    "v8.78.0: additive on the wire, and no change on a host that does not summarise. On a host with SESSION_HISTORY_COMPACTION=true, when an encrypted WebSocket chat's stored messages leave the model's window, every document the user attached in them (a block from a line `=== FILE: <name> ===` to a line `=== END OF FILE ===` inside a user message) and every image the host still holds of them stays in the model's input word for word, in one block after the summary and before the recent messages; the messages themselves are rendered as stored. Attachments may take up to three quarters of the usable window; past that the least recently sent are dropped, summarised as before, and named to the model. stream_end.usage gains, on every turn this applies to, history_documents_kept, history_documents_dropped, history_images_kept and history_images_dropped: arrays of [message, ordinal] for every FILE block and image of every stored message before the window (numbers only; message = index of the stored message, ordinal = its place among that message's blocks or images, from 0). Absent when it does not apply. /v1/version gains capabilities.sessionHistoryKeptDocuments and sessionHistoryKeptImages. New optional setting SESSION_HISTORY_KEEP_ATTACHMENTS (unset, empty or true = on where summarising is on; false = off = 8.77.0; anything else refuses the start); keeping needs a window of 65,536 tokens or more. Nothing new is billed, proven or published; no document name, text or digest is logged (one numbers-only log line per turn with a kept block). Feature marker session-history-kept-attachments.",
    // v8.77.0 - a session's state belongs to its owner (Dec 2026); no change for sdk-core clients
    "v8.77.0: BEHAVIOUR: a session's host-held state (conversation, images, summary, uploaded document vectors, the conversation backup's buffer and recovery key) is kept per job and client key (the signed init's job and its recovered signer), or per connection for a plaintext session or an encrypted one whose jobId is not a number; the wire session_id is a label only and is never read as a job on the encrypted path. uploadVectors and searchVectors on a connection with no session start that passed are refused SESSION_AUTH_DENIED (no shared default-rag-session); stream_cancel stops only this connection's sessions. An init with no session_id takes its job number as its label. The checkpoint backup is published under the job number of the proofs it rides on; image, transcode and LTX rate limits count per job. Feature marker session-state-owned.",
    // v8.76.0 - the host enforces its own access rule (Dec 2026); additive on the wire, two behaviour changes
    "v8.76.0: BEHAVIOUR: at a session's first billed turn the host checks (1) that the session's on-chain record names THIS host, else the turn is refused with the new code SESSION_WRONG_HOST (every host; before, served unpaid), and (2) on a host whose own registry metadata says \"access\": {\"mode\": \"private\", ...}, that the session's depositor is on its list, else HOST_PRIVATE (card sessions funded by a configured vault pass). Both: error frame, then stream_end with tokens_used 0 for a prompt; HTTP 403 on POST /v1/inference; nothing billed; the deposit of a refused session stays locked until the client completes it. DEPOSIT_CHECK_FAILED now also when the host's own registry entry cannot be read for a wallet-paid session (the last good rule is used for up to 10 minutes). No SDK release is needed. Feature marker host-access-rule.",
    // v8.75.1 - follow-up to the deposit guard (Dec 2026); additive, no wire change
    "v8.75.1: additive, no wire change: a completion waits for the claim slot; a proof refused `Not active` is not retried and the session is announced as ended.",
    // v8.75.0 - the deposit guard (Dec 2026); additive on the wire, one behaviour change
    "v8.75.0: BEHAVIOUR: a host stops when a session's deposit is used up. A reply is cut at the last token the deposit pays for (stream_end carries finish_reason \"length\" and the new field deposit_exhausted: true; the sealed word of encrypted_response stays stop), and a later turn is refused before any work with the new code DEPOSIT_EXHAUSTED (error frame, then stream_end with tokens_used 0 for a prompt; HTTP 402 on POST /v1/inference). Also new: DEPOSIT_CHECK_FAILED when the session cannot be read from the chain at its first billed turn (503 on REST; before, the turn was served), DEPOSIT_BELOW_MINIMUM for a new session whose deposit does not cover its first charge (402), and SESSION_SETTLED for a session that has already ended on chain (before, served unpaid). A first claim is the session's own proofInterval (before, always 1000) and is not padded again after a node restart. Before 8.75.0 the host served on past the deposit, unpaid. No SDK release is needed. Feature marker deposit-guard.",
    // v8.74.0 - settles after the reply (Dec 2026); additive, no wire change
    "v8.74.0: additive, no wire change. A session the node settles while a reply (or an image generation) is being written is settled after that reply has ended and been counted, at most SESSION_SETTLE_TURN_WAIT_SECS (default 900) later; before, the reply ran on but its tail after the final proof was never billed. New prompts on the session are still refused from the moment of the decision. Feature marker settles-after-reply.",
    // v8.73.0 - web search in region through Mojeek (Dec 2026); additive, nothing changes unless configured
    "v8.73.0: additive. New provider setting SEARCH_PROVIDER=mojeek with MOJEEK_API_KEY: the node then searches through Mojeek ALONE (no Brave, Bing or DuckDuckGo fallback; no cross-user result cache). A node with FABSTIR_REGION=uk still refuses to start with web search on, EXCEPT with SEARCH_PROVIDER=mojeek, MOJEEK_API_KEY set and CONTENT_FETCH_ENABLED=false (result pages are not fetched in a region; the model gets Mojeek's snippets). New on /v1/version: capabilities.webSearch (bool) and capabilities.webSearchInRegion (true only on a regional node whose search is the in-region one); feature marker web-search-in-region. With no setting changed, every host behaves as on 8.72.0.",
    // v8.72.0 - a cancelled turn bills what was sent; the client-held mark (Dec 2026); additive on the wire
    "v8.72.0: additive on the wire. BILLING CHANGE on a cancelled turn only: what was sent, what the host stores and what is billed now end at the same frame, and tokens_used in the cancelled stream_end is the billed count for the reply (before, a token generated just before the cancel took effect was billed although its frame was never sent). A frame counts as sent when the host's write to the socket returned without error. A turn that runs to its end is billed exactly as before. The cancelled stream_end carries vlm_tokens where image reading was billed before generation. A closed socket stops generation, as stream_cancel does. On a tool-calling turn a parsed change never describes text that has not been sent (tool calling wire contract version 1.1). New optional boolean client_held_conversation in the encrypted payload of a prompt request: true means the client holds the whole conversation, so the host puts no stored history in front of it and stores nothing of the turn (until now only a conversation with a system message or an earlier assistant turn was recognised, by its shape; a single user message was taken as the next turn of the host-held chat). Absent or false: unchanged. Not a boolean: INVALID_REQUEST, nothing billed. Markers: cancelled-turn-bills-sent, client-held-conversation-mark.",
    // v8.71.0 - tool calling by the model's own chat template (Dec 2026); additive, off unless LLAMA_TOOL_CALLING=true
    "v8.71.0: additive on the wire, and no change on a host that keeps its settings. Every host now states capabilities.toolCalling on /v1/version (false unless the host set LLAMA_TOOL_CALLING=true AND its chat model passed the node's load check; then the features list also carries tool-calling-v1). Such a host takes `messages` (OpenAI chat messages) with optional `tools`, `tool_choice` and `parallel_tool_calls` inside the encrypted payload of an encrypted WebSocket message, renders them with the model file's own chat template and reads the reply with the same template's parser. The raw stream, the frame count, the billing and the output hash are those of a `prompt` turn; two encrypted objects are added: payload.parsed on a chunk (changes to display) and payload.message on encrypted_response (the final message with tool_calls, finish_reason, parse and deltas_match). On such a turn the AADs carry the request id, which is required. New refusal code TOOL_CALLING_INVALID_REQUEST; TOOL_CALLING_UNAVAILABLE now also answers `messages` or `tools` sent to a host that does not offer them, in a LoRA session, on the plaintext WebSocket and on REST (400). A conversation longer than the context is refused with TOKEN_LIMIT_EXCEEDED before anything is generated. Images on a `messages` request: on a host that also reads images with the chat model itself (capabilities.imageInput), each entry of `images` may carry `message`, the index of the user message it belongs to (the last user message without it); up to MAX_IMAGES_PER_REQUEST (16) over the request, not billed, usage.image_tokens as on a prompt turn; any other host refuses them with IMAGE_INPUT_UNAVAILABLE. A qwen4 host still refuses tool markup sent as a `prompt` (the refusal's sentence now says to send tools as `messages` and `tools`), now also when its system turn holds a <tool_call> (how the older bridges describe their tools, without a <tools> block). The contract is docs/TOOL-CALLING-WIRE-CONTRACT.md (version 1). Markers: tool-calling-capability, and tool-calling-v1 on a host that offers it.",
    // v8.70.0 - Qwen4 chat template, llama.cpp v1.1.1 (Dec 2026); additive on the wire
    "v8.70.0: additive on the wire, and no change on a host that keeps its settings. llama.cpp is v1.1.1. New value MODEL_CHAT_TEMPLATE=qwen4 for Qwen4-35B-A3B: the thinking modes map to its efforts (disabled = off, low = low, medium, enabled and unset = high, high = xhigh), and the reasoning opener at the front of the first chunk is \"<think>\" with no newline (ChatML hosts still send \"<think>\" and a newline). New refusal code TOOL_CALLING_UNAVAILABLE, sent only by a qwen4 host: a conversation that carries tool definitions, tool calls or tool results (in a client-held prompt or in conversation_context) is not run; error frame then stream_end with tokens_used 0 on the WebSocket, 400 on REST; nothing is billed. Agents that write tools into the prompt keep working on ChatML hosts. On every template, chat markers hidden in message text behind control characters or nesting are now removed too; ordinary text is unchanged. Markers: qwen4-chat-template, llama-cpp-v1.1.1, tool-calling-unavailable-code, chat-marker-cleaning-hardened.",
    // v8.69.0 - native image input (Dec 3, 2026); additive, off unless the host sets LLAMA_MMPROJ_PATH
    "v8.69.0: additive on the wire. A host with LLAMA_MMPROJ_PATH (and LLAMA_MMPROJ_SHA256) reads images attached to an encrypted WebSocket chat message with the chat model itself; capabilities.imageInput is true. Images are not billed; stream_end.usage gains image_tokens and images_carried on a turn whose prompt holds images (vlm_tokens never appears on such a host). The prompt commitment of such a turn covers the images' SHA-256 digests (\"fabstir-prompt-images-v1\" format, docs/API.md); a text turn commits as before. New refusals: images on the plaintext WebSocket or in a LoRA session, or for another model, IMAGE_INPUT_UNAVAILABLE; a message over 40 MB of images, a chat or host over its image budget, IMAGE_INPUT_TOO_MANY. On every host, /v1/ws now accepts messages and frames up to WS_MAX_MESSAGE_BYTES (default 128 MiB; before 64 MiB per message and 16 MiB per frame). Marker: native-image-input.",
    // v8.68.1 - the summary's time limit on the progress frame (Dec 2, 2026); additive
    "v8.68.1: additive on the wire. The {type:history_compaction, state:started} frame gains limit_secs, the host's SESSION_HISTORY_COMPACTION_MAX_SECS: the summary is written or abandoned within that many seconds of the frame arriving (the limit runs from before the frame), then the host reads the turn's own prompt. Nothing else changes. Marker: compaction-limit-on-frame.",
    // v8.68.0 - summarising a long chat on the host (Dec 2, 2026); additive on the wire, off unless the host sets it
    "v8.68.0: additive on the wire, and no change at all on a host without the new setting. New optional settings SESSION_HISTORY_COMPACTION (true = on; unset, empty or false = off = 8.67.12) and SESSION_HISTORY_COMPACTION_MAX_SECS (default 90, minimum 10). With it on, when an encrypted WebSocket chat's stored conversation no longer fits the model's window, the model's input starts with a summary of the messages that left, written by the host, then the recent messages word for word; before, the oldest messages left with nothing in their place. The summary's tokens are not billed, not part of a proof and not published; the stored messages are kept, and going back to before the summarised part gives the model the real messages again. A summary is written once per step of the window (about half the window of new conversation), inside the turn that causes it, within the time limit; if it cannot be written the turn runs as in 8.67.12. /v1/version gains capabilities.sessionHistoryCompaction. stream_end.usage gains history_messages_summarised (stored messages the summary in this turn's input stands for; 0 = none; present whenever history_messages_held is; summarised + used <= held). Before the host starts writing a summary it sends {type:history_compaction, state:started, session_id, id?}; the first token can follow up to the time limit later. A prompt may carry history_compaction:false (encrypted payload first, then the outer message) to have no summary for that turn; true or absent = the host's setting; it cannot turn it on where the host has it off. Marker: session-history-compaction.",
    // v8.67.12 - full-range client seeds (Dec 1, 2026); no wire change
    "v8.67.12: no wire change. A client seed of 4294967295 or more now gives a repeatable reply (it became random, or repeated a smaller seed's reply, in 8.67.11). Seeds below that behave exactly as in 8.67.11. A seeded request no longer uses session context reuse, so it repeats exactly; unseeded requests are unchanged",
    // v8.67.11 - think opener in the first token's frame (Dec 1, 2026); no wire change
    "v8.67.11: no wire change. The think opener now arrives at the front of the first streamed token's text instead of as a frame of its own; the streamed text is identical. Fixes 8.67.10 billing one extra token per reply. Also additive: an unsigned integer seed on a prompt (encrypted payload first, then the outer message; REST and the unencrypted request too) seeds the sampler; any other value is ignored",
    // v8.67.10 - template-exact Qwen rendering; random seed by default (Dec 1, 2026); no wire change
    "v8.67.10: no wire change. With a thinking level set, a ChatML prompt ends with <think>\\n and the engine streams that opener to the client before the first generated token (it is not counted as a token), so clients see the same text as before. Earlier assistant turns of a client-held conversation without a think block get an empty one. A request with no seed now samples with a random seed: the same prompt no longer always gives the same reply; a client that wants repeatable output sends a seed",
    // v8.67.9 - client-held ChatML conversations rendered as sent (Dec 1, 2026); no wire change
    "v8.67.9: no wire change. A prompt that is entirely <|im_start|>ROLE ... <|im_end|> blocks ending in an open assistant turn (roles system, user, assistant, tool, observation) is rendered as those messages on a ChatML model, without the session's stored history and without being stored; tool and observation turns become user turns wrapped in <tool_response>. Such a prompt counts only when it has a system message or an earlier assistant turn and the model's template is ChatML; a single pre-formatted user turn, any other prompt (the Platformless UI's User:/Assistant: transcript included) and any non-ChatML host are handled exactly as before. Session context reuse still applies (it matches on tokens). Web search results go in as a user turn before the open assistant turn. Consecutive tool results share one user turn. A session's history_messages_used is 0 for such a turn. Also: a request with no max_tokens gets 32,768 (was the whole remaining context in 8.67.7 and 8.67.8, and 4,000 before); null counts as absent; an unreadable max_tokens gets 4,000. The INVALID_REQUEST stream_end now carries session_id",
    // v8.67.8 - max_tokens optional everywhere; unreadable WebSocket request answered (Nov 30, 2026); additive
    "v8.67.8: additive. REST /v1/inference and an unencrypted WebSocket inference request no longer require max_tokens: absent means no cap of the node's own, as on the encrypted path since 8.67.7. A WebSocket inference request the node cannot read now gets {type:error, code:INVALID_REQUEST, message, session_id, id?} followed by {type:stream_end, reason:error, tokens_used:0, id?}; before, nothing was sent",
    // v8.67.7 - no 4,000 token default (Nov 30, 2026); no wire change
    "v8.67.7: no wire change. A prompt with no max_tokens (in the encrypted payload or the outer message) is no longer capped at 4,000 generated tokens: it may run to the end of the context window (context_size - prompt_tokens) and then ends with finish_reason=length. Clients that send max_tokens are unaffected. A client that relied on the 4,000 default to bound cost must now send its own max_tokens; generated tokens are billed as before",
    // v8.67.6 - whole history on every host; history view counts (Nov 30, 2026); additive on the wire
    "v8.67.6: additive on the wire. stream_end.usage gains history_messages_held and history_messages_used (the stored messages the host holds for the session when the prompt is built, and how many of them, always the most recent, are in the model's input; absent for an aside and when there is no session). The encrypted session_init_ack gains history_messages_held (0 = the host holds nothing: send attached documents again). Behaviour change on hosts WITHOUT LLAMA_SESSION_CONTEXT_REUSE: an encrypted WebSocket chat's prompt now holds all stored history that fits, not the last 10 messages, so prompt_tokens grow with the chat and each turn reads the whole conversation; a transcript that goes back (regenerate, edit, branch) now cuts the stale turns from the stored history; a prompt that is not a turn of the chat (a compaction prompt) is answered on its own and not stored. A pasted, labelled transcript that begins with User: and holds some but not the last of the stored replies is read as going back and cuts the stored history (already so with reuse on). With reuse on, a session that got no reuse owner in 8.67.5 (a LoRA session, no job id or no session key) now also gets the whole history, going back and asides; other sessions on such a host behave as in 8.67.5 apart from the new fields. The proof's input hash covers the longer prompt. Web search results get 4,096 tokens of room when the window is chosen. Markers: whole-history-every-host, history-view-counts.",
    // v8.67.5 - rollback points after a full read (Nov 30, 2026); nothing changes on the wire
    "v8.67.5: no wire change, and no change with LLAMA_SESSION_CONTEXT_REUSE off. With reuse on, a full read of a chat now leaves a rollback snapshot at each of the last three reply starts (before: only at the reply about to be written), so an edit of either of the last two messages right after a full read restores a snapshot instead of reading the whole conversation again. Fault found in hands-on testing on 8.67.4: after an idle drop, each edit of the message just sent took the full read (25 s on a 36,000 token chat). Marker: full-read-rollback-points.",
    // v8.67.4 - a settled job's conversation leaves memory; reuse capability advert (Nov 29, 2026); nothing changes on the wire
    "v8.67.4: no wire change. On every host a settled job's conversation (session history, vectors, buffered checkpoint messages) is removed from the node's memory at settlement; before, it stayed until the process stopped and the store refused new sessions after 1,000. /v1/version gains capabilities.sessionContextReuse (true when LLAMA_SESSION_CONTEXT_REUSE is on): a client should not send context-compaction prompts to such a host. With reuse on, a prompt that carries part of the stored conversation but is not its next turn (a compaction prompt) is answered on its own and not stored; the stored history is cut only for a transcript of the plain chat shape; a reply the client holds only in part still anchors the transcript. Markers: settled-history-release, session-context-reuse-capability.",
    // v8.67.3 - session context reuse (Nov 29, 2026); nothing changes on the wire
    "v8.67.3: no wire change. New optional settings LLAMA_SESSION_CONTEXT_REUSE (unset = off = unchanged) and LLAMA_SESSION_CONTEXT_IDLE_SECS (default 600). With reuse on, an encrypted WebSocket chat's prompt is built from all stored history that fits the context (not the last 10 messages) and follow-up turns start sooner; when the client's transcript shows it went back (regenerate, edit, branch), the stored history is cut to the point the transcript still holds. On every host: when a client inlines the previous reply without its thinking block, the latest user message is now extracted instead of the whole transcript being taken as the new message. Marker: session-context-reuse.",
    // v8.67.2 - images refused instead of dropped (Nov 28, 2026)
    "v8.67.2: BREAKING: a client sending images to a node without vision now gets an error (IMAGE_INPUT_UNAVAILABLE, then stream_end with tokens_used 0) instead of a silent drop; an image the sidecar cannot read gives IMAGE_INPUT_FAILED; more than MAX_IMAGES_PER_MESSAGE (default 8) images gives IMAGE_INPUT_TOO_MANY; POST /v1/inference with images gives 400 IMAGE_INPUT_UNAVAILABLE. Nothing is billed for a refusal. /v1/version gains capabilities.imageInput. Markers: image-input-capability, image-input-refused-without-vision.",
    // v8.67.1 - session_init_ack gains two integer fields (Nov 28, 2026); additive, nothing removed
    "v8.67.1: session_init_ack gains other_connections and work_in_flight (integers, on every ack). Additive; a client that ignores unknown fields is unaffected. Marker: init-ack-connection-count.",
    // v8.67.0 - UKH1 UK host on 3XS-Z (Nov 27, 2026)
    "v8.67.0: the proof journal's prompt and response hashes are now HMAC-SHA256 keyed commitments (key = HKDF-SHA256 of the session key with info \"fabstir-proof-content-v1:<job id>\"), no longer plain SHA-256; a client comparing them with SHA-256 of its content must recompute with its session key. llama-cpp-2 0.1.161. New optional settings LLAMA_CPU_MOE_LAYERS, LLAMA_USE_MMAP, LLAMA_THREADS, LLAMA_THREADS_BATCH, ROPE_SCALING, YARN_ORIG_CTX, LLAMA_TOP_K, FABSTIR_REGION (all unset = unchanged). Marker: proof-content-keyed.",
    // v8.66.0 - NP1: no plaintext user content leaves the node (Nov 23, 2026)
    "v8.66.0: checkpoint deltas are uploaded only encrypted to the session's recovery key; a session without one (REST /v1/inference, plaintext session_init, an encrypted init without recoveryPublicKey) gets no delta and an empty deltaCID with its proof, so it has no conversation recovery. Web search runs only on an explicit web_search: true. GET /v1/transcode/:task_id and POST /v1/transcode are removed (404); /v1/transcode/capacity stays. Markers: checkpoint-deltas-encrypted-only, web-search-opt-in.",
    // v8.65.4 - own delivered results are not input-checked again (Nov 22, 2026)
    "v8.65.4: in LTX_CONTENT_CHECKS=enforce a clip or still that is byte-identical to a result this host delivered after its own checks is not sent to the content-check service as an input; the node keeps a record of delivered-result hashes in LTX_CLEARED_RESULTS_FILE (default cleared-results.json in LTX_EVIDENCE_DIR; hashes only, 7 days, 4096 entries). It must not lie inside a renderer folder (it is held to the same rule as the refusals file). Without it everything is checked as before.",
    // v8.65.3 - Cut-out result check skipped on an empty prompt (Nov 22, 2026)
    "v8.65.3: the result of a Cut-out (Alpha) job (ltx-alpha-hdr or ltx-alpha-chain-hdr) is no longer sent to the content-check service when LTX_CONTENT_CHECKS=enforce, the prompt is exactly empty and every input of the job (the previous-part clip of a chained part included) was checked and passed in that job; the result of a job given a prompt, and of every other template, is checked as before. Terms and privacy policy wording follows (the Terms already say every result is checked except VFX Passes).",
    // v8.65.2 - an explicit web_search: false is honoured (Nov 21, 2026)
    "v8.65.2: POST /v1/inference and the WebSocket path no longer run a web search when the request says web_search: false (or webSearch: false). Search-intent detection from the prompt now applies only when the field is absent. A client that sent false and relied on detection must omit the field or send true.",
    // v8.65.0 - content checks on the video path (Nov 12, 2026)
    "BREAKING (LTX/relight hosts): LTX_CONTENT_CHECKS=off|shadow|enforce is REQUIRED whenever COMFY_URL or RELIGHT_URL is set; missing or unknown stops the node. shadow also needs LTX_CONTENT_CHECKS_SHADOW_UNTIL (YYYY-MM-DD), LTX_CHECKS_SOCKET, LTX_CHECKS_STAGING_DIR and LTX_CHECKS_STAGING_DIR_SERVICE. enforce also needs COMFY_INPUT_DIR and COMFY_OUTPUT_DIR (writable; RELIGHT_INPUT_DIR and RELIGHT_OUTPUT_DIR too when RELIGHT_URL is set), LTX_EVIDENCE_PUBKEY, LTX_EVIDENCE_DIR and LTX_CHECKS_BUNDLE_HASH",
    "BREAKING (LTX/relight hosts): the template bundle must be allowListVersion 50 or later (the four prompt-improvement graphs no longer load gemma-3-12b-it-abliterated_lora_rank64_bf16.safetensors; their template hashes moved). An older bundle is not loaded and every video job is refused. The provenance signer must allow node 8.65.0 and bundle 50",
    "BREAKING (LTX wire, enforce and shadow hosts only): two new ltx_error codes after accept, CONTENT_REFUSED (final) and CHECK_UNAVAILABLE (try later; also sent before accept while the check service is not ready or an address is paused after repeated refusals); neither bills anything. A new ltx_progress stage \"checking\". An input or prompt the check cannot read is refused with VALIDATION_FAILED after accept. With LTX_CONTENT_CHECKS=off the wire is unchanged",
    "v8.65.0: where COMFY_INPUT_DIR and COMFY_OUTPUT_DIR are set (any mode), each job's uploaded inputs and its outputs are deleted from the renderer's folders when the job ends",
    // v8.64.0 - AI provenance (Nov 9, 2026)
    "BREAKING (LTX/relight hosts): generation now REQUIRES provenance: PROVENANCE_SIGNER_URL (the provenance signer; this host's address on its allow-list and this node version in its node_versions), HOST_PRIVATE_KEY, PROVENANCE_FFMPEG (the pinned static ffmpeg 7.0.2, sha256 e7e7fb30..., shipped in Dockerfile.production at /opt/provenance/ffmpeg) and a template bundle whose every template has a provenance class (bundle v49). Without them LTX and relight are disabled at startup (jobs answer 503); a bundle with an unclassed template is not loaded",
    "BREAKING (LTX wire): every job reserves a manifest slot at accept; a signer outage refuses the job with CAPACITY PROVENANCE_UNAVAILABLE before any GPU time. A marking failure after generation ends the job with PROVENANCE_FAILED: nothing uploaded, no proof, not billed. Delivered mp4s carry a C2PA manifest (bytes added: the reserve + about 2 KB); EXR frames carry the platformlessai:provenance header attribute",
    "v8.64.0: serde_json preserve_order is now on node-wide (pulled in by c2pa); hashed/signed JSON already sorts its keys, and the transcode step attestation and registration metadata are sorted explicitly so their bytes are unchanged",
    // v8.63.1 - settled sessions over REST (Nov 8, 2026)
    "v8.63.1: POST /v1/inference naming a session the node has settled (job_id, or session_id) answers HTTP 409 {error: SESSION_SETTLED, code: SESSION_SETTLED, job_id, message} instead of an unbilled answer",
    // v8.63.0 - settled-session notice (Nov 8, 2026)
    "v8.63.0: once the node has decided to settle a session, prompts, vector upload and search, image generation, LTX and training on it get a plaintext error SESSION_SETTLED (prompts also get stream_end) instead of being answered unbilled; a transcode keeps its encrypted SESSION_SETTLED. Inits, transcode_result and the cancels are not refused",
    // v8.62.3 - bounded chat streaming writes (Nov 5, 2026)
    "v8.62.3: a chat stream write still parked after CHAT_WS_WRITE_TIMEOUT_SECS (default 90 s), or failed, stops generation and closes the connection, which the normal disconnect path settles; before, a client that held the socket but stopped reading parked the stream, the model and the session until the expiry sweeper",
    // v8.62.2 - transcode final claim (Nov 5, 2026)
    "v8.62.2: the final claim of a session transcode lands as one proof once the model rate covers what is owed (or every half proof window), and waits up to the time the rate needs plus 120 s; 8.62.1 claimed every second or so and gave up after a flat 120 s, withholding long jobs as BILLING_FAILED",
    "v8.62.2: a transcoder GetTranscoded status_code other than 200 ends the run at once: transcode_error VALIDATION_FAILED for 400, TRANSCODE_FAILED otherwise (previously ignored until the 30 min TIMEOUT)",
    "v8.62.2: a session completed by someone else during the final claim now reports SESSION_NOT_BILLABLE (was BILLING_FAILED), as it does mid-run",
    // v8.62.1 - transcode outputs wait (Nov 4, 2026)
    "v8.62.1: a session transcode whose outputs are not listed within TRANSCODE_OUTPUT_WAIT_SECS (default 120 s) of reaching 100% fails with the new transcode_error code OUTPUTS_NOT_READY (not billed); 8.62.0 gave up after 10 s and held such jobs as MODERATION_UNAVAILABLE",
    "v8.62.1: a sourceCid without its storage network (e.g. a bare CID instead of s5://<cid>) is refused before the sidecar: VALIDATION_FAILED on the WebSocket, 400 on POST /v1/transcode (the sidecar dropped such CIDs while reporting in progress until the 30 min TIMEOUT)",
    // v8.62.0 - SCI-C session job completion (Nov 3, 2026)
    "v8.62.0: a dropped connection no longer stops a session transcode; only transcode_cancel does. The run bills and its result is fetched with {action: \"transcode_result\", taskId} on a new connection (feature session-job-completion)",
    "v8.62.0: session transcodes are refused at accept when the session cannot pay safely (SESSION_NOT_ACTIVE, PROOF_WINDOW_TOO_SHORT, SESSION_LIFETIME_TOO_SHORT, DEPOSIT_EXHAUSTED, SESSION_INIT_REQUIRED, RESULT_STORE_UNAVAILABLE, ...); transcode_complete billing gains provenTokens",
    "v8.62.0: session keys are per connection; every connection must send its own encrypted_session_init",
    "v8.62.0: idle sockets are pinged after 30 s and closed when the Ping is unanswered for 60 s",
    // v8.60.7 - K4: stored prompt encodings and chained parts (Oct 20, 2026)
    "FEATURE (LTX allow-list): an entry may carry `fixedPrompt`; a job on it whose prompt differs is refused pre-accept (VALIDATION_FAILED), and its template needs no `Prompt` handle (it loads its prompt pre-encoded with LTXVLoadConditioning). Every stored file a template loads must be listed by ComfyUI's /object_info before accept, else CAPACITY with `STORED_ENCODING_MISSING:` (or `STORED_ENCODING_UNVERIFIED:` when ComfyUI cannot be asked). FEATURE (LTX patcher): a template's VHS_LoadVideo titled \"Previous part\" (at most one) is set post-accept to read only its video's last 17 frames; a previous part under 18 frames fails post-accept. No change for entries and templates without them",
    // v8.60.6 - LTX memory between modes (Oct 18, 2026)
    "BEHAVIOUR (LTX handler): the LTX ComfyUI is sent /free (unload models, free memory) before a job of a different template than the previous one; same-template jobs keep their resident models. LTX_FREE_ON_TEMPLATE_CHANGE=0 turns it off",
    // v8.60.5 - Slow Motion (Oct 18, 2026)
    "FEATURE (LTX job): optional `speed` in [0.025, 1.0], patched onto the template's `Speed` handle; a speed for a template without one, or a Speed template without a speed, is refused pre-accept. FEATURE (LTX patcher): an optional `Frames` handle receives the job's frame count. No change for any template without those titles",
    // v8.60.4 - 4K Refine (Oct 18, 2026)
    "FEATURE (LTX allow-list): resolution rule `div64-uhd` (sides /64, at most 3840x2176) and an entry `maxTokens` (a job over ceil(frames*w*h/1000) is refused like one over `maxFrames`; the published bundle advertises it). No change for entries without them",
    // v8.60.3 - short clips (Oct 17, 2026)
    "FEATURE (LTX allow-list): an entry may carry `minFrames`; a job under it is refused like one over `maxFrames`, and the published bundle advertises it. No change for entries without it",
    // v8.60.2 - reference strength (Oct 17, 2026)
    "BEHAVIOUR (LTX patcher): on a template with a node titled \"Reference guide (frame -1)\" (ltx-restore25-ref-hdr) the job `strength` is patched onto that guide only; before, it was patched onto every LTXAddVideoICLoRAGuide, which also weakened the shot's own guide. No change for any other template",
    // v8.60.1 - LTX 2.5 tiled-fusion templates (Oct 13, 2026)
    "FEATURE (LTX patcher): a template whose only seed handle is LTXVTiledFusionSampler (`seed`) is now accepted and gets the job seed; resolution rule `refine-hd` added. No change for existing templates",
    // v8.60.0 - VFX Passes (Oct 6, 2026)
    "FEATURE (LTX handler): templates may name a sidecar family (`sidecar: \"relight\"` in the allow-list, bundle v27); relight jobs route to RELIGHT_URL, are admitted by the sidecar's free VRAM and pins (CAPACITY + GPU_BUSY: / SIDECAR_UNAVAILABLE + SIDECAR_PIN_MISMATCH:), run under RELIGHT_JOB_TIMEOUT_SECS and a RELIGHT_JOB_DEADLINE_SECS whole-job deadline, re-read the session after the finalising gate, and withhold delivery only when the session closed AND the proof did not land. The node refuses to start with RELIGHT_URL set and MAX_CONCURRENT_GENERATIONS != 1. LTX jobs are unchanged except that, when a relight sidecar is configured, it is emptied (/free) before each LTX job",
    // v8.59.1 - NM1 D24/D25: RPC-lag fixes (Oct 5, 2026)
    "FIX (LTX): D20's session gate treated a session its RPC had not seen yet (an all-zero model and an all-zero sessionJobs record) as a verdict and refused just-opened sessions as \"no model id\" — t2v above all, found by end-session (g)'s paid smoke on 8.59.0. It now re-reads both every 2 s until the session is visible or 15 s have passed, then judges as before (a session that never appears, or a model-less one, is still refused); an Err or an undecodable record still refuses at once (D24)",
    "NOTE (LTX): the wait runs after ltx_accepted, holding the generation slot; a job naming a session id that never appears now holds it for about the 15 s budget plus one 2 s gap and its reads (≈ 16-18 s) instead of one RPC round trip (documented, D24)",
    "FIX (FC1.6): resolve_depositor cached ANY successful read, and an unseen session decodes to the zero depositor without an error — so an init racing the session's visibility skipped the vault check and the zero stayed cached for that job id (a later vault-paid session could then be used without authorisation). A zero depositor is now never cached and is retried; still zero after the attempts (now 10, ≈ 11 s) → the init is DENIED, fail closed (D25)",
    // v8.59.0 - NM1: LTX 2.5 new modes (Oct 4, 2026)
    "BEHAVIOUR (LTX): templates v26 — two new templates (`ltx-alpha-hdr`, `ltx-layout-hdr`) and two edited 2.3 templates (`ltx-sdr2hdr-hdr` gains `transfer: logc3`, `ltx-iclora-hdr` gains `refine_steps` and its frame fix), so their template hashes change; the other eleven are byte-identical. The new templates and the edited sdr2hdr REQUIRE the new sidecar image (ComfyUI core 0.38.0 + the LTX 2.5 weights, `scripts/build-ltx-sidecar.sh`); both edited templates also run on the old image (rollback)",
    "BEHAVIOUR (LTX): the node refuses, at 0 tokens and before any GPU work, a job whose template is not the model its session was opened (and priced) for, any LTX job without an on-chain job id, and a job whose proof could not land (a session settled or timed out, another host's, or one whose remaining deposit does not cover the job) — two concurrent chain reads per job, retried; a SUSTAINED RPC outage now refuses LTX jobs after escrow (D20)",
    "BEHAVIOUR (LTX): wherever a template advertises `exactControl` and LTX's grid can deliver every billed frame ((billed - 1) % 8 == 0), the control clip must carry the FULL billed count — one frame short is refused before GPU work (iclora used to accept it and deliver 113 of 121) (D3)",
    "BEHAVIOUR (LTX): frame-grid templates take `frames` (121, 145, ... on the 8k+1 grid, 24 or 25 fps) with no `duration`, bounded by the entry's `maxFrames` (Alpha 145, Layout 361) and `resolutionRule` (`div64-fhd`) (D7, D21)",
    "BEHAVIOUR (LTX): a control clip whose audio cannot pass through the pinned graphs (no audio track, an empty track, more than two channels, or an unreadable audio box) is delivered WITHOUT audio instead of failing on ComfyUI 0.38 — the patcher removes the VHS_VideoCombine / CreateVideo audio pass-through (a third sanctioned runtime structural edit, census-first, fail-closed); sdr2hdr no longer fails after the full render on 3/4/8-channel audio; 5.1 audio, which VHS garbled and core's save kept on sdr2hdr's preview, is now dropped (D23)",
    "INTERNAL (LTX): `ComfyClient::outputs` returns only the deliverables (`type == \"output\"`, sorted by filename) — the filter the handler applied inline since M0, now shared with the live test (D22); no delivery changes",
    "BEHAVIOUR (all chains): with no RPC_URL set, the node falls back to BASE_SEPOLIA_RPC_URL and then the keyless public endpoint https://base-sepolia-rpc.publicnode.com — no metered provider key ships in the binary",
    // v8.58.0 - Phase 5: GPU CC mode from signed evidence (Sep 22, 2026)
    "SECURITY/BREAKING (broker): `require_cc_mode: On` is now enforced against the SIGNED per-GPU EAT claims `secboot` and `dbgstat` rather than recorded as node-asserted. NVIDIA publishes no literal CC-mode claim, but DevTools mode attests with the debug facilities enabled, so `secboot: true` plus a `dbgstat` in the disabled family rules DevTools out (Phala, 2026-09-22, closing gap G-6; design D14a). Two limits stated plainly: that mapping is NVIDIA's documentation plus Phala's confirmation, not something this chain has observed fail, and gate B-8 captures the real values on the first H200; and the pair does NOT separate CC On from Off, which stays with the measured in-guest collector's NVML reading (new gap G-6a). A broker of this version refuses releases that v8.57.0 and earlier allowed. In practice, for the booking, it cannot: the new row fires only when `secboot` is false or `dbgstat` is not in the disabled family, and any policy that already sets `require_secure_boot: true` and `require_debug_disabled: true` refuses those same GPUs at the existing rows. Every signed Phase-5 policy does (the CPU rounds' archived `policy-signed*.json` and the test fixture all carry the three), so on the day's policy this change cannot refuse a release v8.57.0 would have made",
    "SECURITY (broker): the step-8 release gate now refuses a non-test keyring entry whose signed claims leave DevTools open EVEN WHEN the policy omits `require_cc_mode`, so `null` is no longer don't-care for a real key; the refusal names both claims. Test entries are unaffected",
    "BREAKING (broker API surface): `CcAssertion::NodeAsserted` and `CcRecord::NodeAsserted` are replaced by `SignedNotDevTools` / `SignedDevToolsOrNoSecureBoot`; `GpuFields::cc_mode` is removed in favour of the derived `GpuFields::cc_assertion()` (a stored copy could disagree with the two claims it came from); `release_gate` takes the raw `&GpuOutcome` as well, so it derives its own verdict from the mapped claims rather than from anything step 7 produced or copied. Logs and captures carry the ONE spelling `CcRecord::label()` (`signed-not-devtools`), never `Debug`",
    // v8.57.0 - Phase 5 P5.5 streaming load + the plaintext's home (Sep 20, 2026)
    "BEHAVIOUR (attested nodes): the encrypted container is STREAMED to `<TEE_CONTAINER_DIR>/<sha256(encrypted_ref)[..16]>.enc` (default /var/lib/fabstir/containers; a compose volume) instead of being held in RAM, under a per-chunk idle timeout (TEE_BLOB_IDLE_TIMEOUT_SECS, default 120) and NO whole-request budget, over HTTP/1.1 only; `Content-Length` is required (a chunked or unbounded body is refused before any byte), TEE_BLOB_MAX_BYTES bounds the .enc (GGUF + 98 B + 16 B per 4 MiB chunk), free space is checked before the first byte (2x the container when the cache and the plaintext share one filesystem). A cached container is reused across restarts: its header (model_id, policy_hash) is checked BEFORE the challenge, a mismatch or an undecodable file is a miss (deleted, re-downloaded, no nonce spent), a fresh download bound to another model/policy is refused before any broker traffic, and a cached container that fails a content check at decrypt is re-downloaded ONCE under the same DEK (an I/O error never evicts the cache). Other keys are pruned from the container dir (one model per process)",
    "BEHAVIOUR (attested nodes): the plaintext's home is chosen by ONE value, TEE_DECRYPT_ON_DISK: unset/0 = tmpfs (TEE_DECRYPT_DIR, today's rule), 1 = the compose volume TEE_PLAINTEXT_VOLUME (/var/lib/fabstir/plaintext), accepted only when its block device is a dm-crypt LUKS device (sysfs dm uuid CRYPT-LUKS..., directly or through one LVM slave), refused otherwise (exit 78). In disk mode purges are unlink-only. At boot the node refuses a container dir inside/around the home or the volume, creates both directories (0700), and SWEEPS leftovers of a previous process (its own plaintext names in both homes, every .part in the container dir) before the policy fetch; the hash-bind step compares the SHA-256 from the decrypt's tee instead of re-reading the plaintext. The Phala composes declare two named volumes (fabstir-containers, fabstir-plaintext) and template TEE_DECRYPT_ON_DISK and TEE_BLOB_MAX_BYTES from the form; the image must be re-cut and its digest re-pinned (tests/phase5_release_pins.rs)",
    // v8.56.0 - Phase 5 P4.5 node-side bundle (Sep 19, 2026)
    "BEHAVIOUR (attested nodes): before fetching the encrypted container the node GETs the broker's /v1/kbs/info and refuses to continue when the broker's keyring class does not fit this node (keyring `test` without TEE_ACCEPT_TEST_RELEASE=1, or with it but a TEE_MODEL_ID that does not start with the bytes `t5t:` (hex 7435743a); keyring `real` with a `t5t:` id); /info is tried three times (10 s budget each, 10 s apart; at most 50 s) on transport-class failures before the load fails. A broker without /info (none was ever deployed) refuses every attested load",
    "SECURITY (attested nodes): a release's `test_release` label must agree with the `t5t:` prefix of TEE_MODEL_ID in both directions or the key is refused before it is decoded; the STARK witness model_hash therefore carries the label (a model_hash starting 7435743a is a test release). CPU gate rounds must use a `t5t:`-prefixed TEE_MODEL_ID",
    "SECURITY (Phala image): collect_gpu_evidence.py refuses a GPU in DevTools (CC development) mode with exit 75 (the attestation report carries no verifiable DevTools claim, gap G-6); the image must be re-cut and its digest re-pinned (tests/phase5_release_pins.rs)",
    // v8.55.0 - Phase 5 attested load path (Sep 18, 2026)
    "BREAKING (every host): HOST_TEE_ENABLED=true now REQUIRES the attested-load variables (TEE_MODEL_ID, TEE_MODEL_PROVIDER, TEE_KBS_URL, TEE_POLICY_URL, TEE_BLOB_URL; TEE_KBS_CA_FILE from the image) and refuses MODEL_PATH / DISABLE_LLM next to them; a plain node with a stale TEE_MODEL_ID is refused too (exit 78, self-explaining). A Phase-4 host that ran the flag with a plain MODEL_PATH must drop the flag before upgrading",
    "SECURITY (attested nodes): the node advertises `tee-attested` only when the flag is on AND the model was not released under the broker's TEST keyring; a test-keyring release is refused outright unless TEE_ACCEPT_TEST_RELEASE=1 (CPU gate compose only). Policy schema 2 (cvm registers as lowercase hex, gpu hwmodel allow-list, cc mode exact, secure boot / debug flags, driver+VBIOS floors, tcb status allow-list) is validated on fetch and at every verify, never coerced",
    "BEHAVIOUR (every host): SIGINT and SIGTERM are handled from the first instruction of main by a watchdog on its own thread (the node is PID 1 in a container, where an unhandled SIGTERM is dropped): during start-up a stop exits 0 at once (attested plaintext unlinked), while serving it runs the orderly path (API drain <= 5 s, P2P leave, plaintext unlink) bounded at 8 s, a second signal exits at once; exits use _exit so a live CUDA context is never torn down under a running decode. Plain nodes: a stop during the synchronous model load now exits cleanly instead of being ignored",
    "BEHAVIOUR (every host): API_PORT / P2P_PORT are parsed and probe-bound before anything expensive; an unparsable or already-bound port refuses at once (plain: exit 1; attested: exit 78 after a 20 s pause)",
    "FEAT (attested nodes): the STARK proof witness's model_hash is the attested on-chain model id (plain nodes keep the sha256(MODEL_PATH) placeholder)",
    // v8.54.0 - Vault-host session guard + C.6 keyed on the authorised client (Sep 2, 2026)
    "SECURITY (hosts with FIAT_VAULT_ADDRESSES set; wallet-only hosts byte-identical): a session init refused by the FC1.6 vault gate no longer leaves the connection's job id pointing at the refused job -- the connection's job id is written once per init arm, AFTER the gate passes. Before, a refused plaintext init naming a vault-paid job left a served connection able to send train/prompt frames billed to that job, and a disconnect completed it as host",
    "SECURITY (vault hosts only): a billed or GPU-bearing frame on a connection with no gate-passed session is refused SESSION_AUTH_DENIED -- the guard sits right after the encrypted payload is parsed (before every action dispatch) and at the head of the plaintext prompt/inference arm; the plaintext wire fallbacks that adopted a job id from a prompt no longer run there; the plaintext inference frame's nested request gets the connection's job_id/session_id like prompt already did; POST /v1/inference is refused outright (billed inference goes over the gated WebSocket). Behaviour change on vault hosts: no job-less renders, no job id on a prompt without an init, no HTTP inference",
    "FEAT (training, vault-paid sessions): the C.6 attempt registry (one in flight per address, post-reject cooldown) is keyed on the backend-authorised client for a vault depositor instead of the shared vault address, so one card customer's real-work reject no longer cools every card customer. SessionSnapshot gains attempt_address (== depositor everywhere but this case); accept_session_for_client / handle_encrypted_train_for_client carry the client; the no-client forms are unchanged",
    // v8.53.1 - Session-init lora visibility (Aug 26, 2026)
    "FEAT: every session init now logs whether the decrypted payload carried lora (and the minted registry key) or not. Session 1126: a client SENT lora, the node never parsed it, and the didnt-ask path is silent by design -- so sent-but-not-parsed and never-sent were indistinguishable in the log. Now one grep separates them",
    // v8.53.0 - GPU CC mode is tri-state (Aug 25, 2026)
    "SECURITY/BREAKING (TEE): GPU Confidential Computing state is now CcMode::{Off,On,DevTools}, not a bool. NVIDIA's --set-cc-mode has THREE values and `devtools` ATTESTS WITH THE MEMORY PROTECTIONS DISABLED. Policy.require_cc_on: bool becomes require_cc_mode: Option<CcMode>, matched EXACTLY; GpuReportFields.cc_on becomes cc_mode",
    "NOTE: this changes the SIGNED Policy shape (canonical_policy_bytes is serde over the struct), so it had to land before any real policy was signed. Nothing was exploitable yet because the Phase 5 report parser does not exist -- which is precisely the risk: a parser handed a bool maps not-off to true, and devtools then satisfies a policy demanding protection",
    "NOTE: the pre-existing suite could NOT catch this -- under a not-off check rejects_cc_off still passes. Two new rows pin it: rejects_devtools_when_the_policy_requires_on, and devtools_is_accepted_only_when_named_explicitly",
    // v8.52.1 - Explicit staged log line (Aug 25, 2026)
    "FEAT: the serve-back staged log now names the job id, byte count and shard count. Without a positive line, a stage that SUCCEEDED and was then rejected by llama.cpp read identically to a stage that FAILED, and inferring success from silence is the failure this surface exists to avoid",
    "NOTE: the line carries the minted registry key deliberately. Isolation comes from that key never being accepted from the wire, NOT from secrecy, and it is the only stable handle correlating a stage with its eviction",
    // v8.52.0 - Advert counting fields (Aug 24, 2026)
    "BREAKING (template authoring): countingRecipe and specialsPerSample are now REQUIRED top-level template keys. A template omitting either fails to load at boot. Previously both were parsed nowhere and silently dropped, so the advert could not publish them",
    "FEAT: the advert publishes template.specialsPerSample and template.countingRecipe. A client cannot infer specialsPerSample; guessing 0 mis-counts every sample and surfaces as DECLARED_TOKENS_MISMATCH on a FUNDED job, which is what pre-escrow counting exists to prevent",
    "FEAT: the advert publishes node-enforced dataset bounds (maxDatasetBytes, maxShardBytes, maxShards, maxManifestBytes, maxBytesPerToken) so a client refuses before an upload rather than after posting the whole dataset",
    "FIX: the training wiring banner rendered the tokenizer note into a format string that still carried its own suffix, printing \"(absent: counting unavailable bytes, pin verified)\"",
    // v8.51.0 - Training advert + tokenizer route (Aug 24, 2026)
    "FEAT: GET /v1/training/advert publishes the pre-escrow fields the LTX AllowListBundle structurally cannot carry (tokenizerSha256, baseServingModelId, alphas) plus the bounds, modelId and pricePerToken. pricePerToken is a decimal string matching train_accepted.billing; token counts stay JSON numbers",
    "FEAT: GET /v1/training/tokenizer serves the tokenizer this host counts with, verified against the template pin at boot and held resident. Strong ETag + immutable caching, If-None-Match (list-aware) answers 304. Clients MUST hash the fetch against the advert before use",
    "NOTE: TRAINING_TOKENIZER_PATH is OPTIONAL. Serve-back (E.2) counts nothing, so a host without a tokenizer still wires training and still serves adapters; the advert reports tokenizer.available=false reason=notServed and the route returns 503. Requiring it would have made every serve-back session answer 'training is not enabled on this node'",
    // v8.46.1 - Context-window clamp (Aug 19, 2026)
    "FIX: max_tokens is clamped to the context room that remains (context_size - prompt_tokens) instead of being taken at face value. The generation loop runs to prompt + max_tokens, so a request crossing context_size previously failed the decode MID-STREAM, after the session's escrow was open and tokens had been billed. It now ends cleanly with finish_reason=length. Requests that already fit are byte-for-byte unaffected",
    "NOTE: this clamps rather than rejects on purpose — a client that always sends a large max_tokens (the product UI sends 16000) is not misbehaving, and most such requests stop at EOS long before the wall. Rejecting up front would refuse requests that succeed today",
    // v8.46.0 - Qwen3.8-27B support + ChatML reasoning-effort control (Aug 18, 2026)
    "FEAT: llama-cpp-2 bumped 0.1.146 -> 0.1.154 — the qwen35 loader now splits n_layer from n_layer_all and consumes the NextN/MTP block, which is what Qwen3.8-27B needs (block_count 65 = 64 trunk + 1 MTP, plus blk.64.nextn.* tensors). On 0.1.146 that GGUF does not load at all: block 64 fell on the recurrent side of the full_attention_interval test and a required ssm tensor was missing",
    "FEAT: MODEL_CHAT_TEMPLATE=chatml now honours thinking mode. DEFAULT_THINKING_MODE / per-request thinking maps to Qwen's own reasoning_effort sentences (low, xhigh) injected at the head of the system message; medium injects nothing, matching Qwen's template; disabled prefills an empty <think></think> on the assistant turn, which is how Qwen suppresses reasoning",
    "NOTE: unset thinking mode leaves the ChatML prompt byte-for-byte as it was before v8.46.0 — Qwen3.6 hosts see no behaviour change until they opt in",
    "NOTE: Qwen3.8-27B is dense 27B, arch qwen35, same tokenizer and ChatML template as Qwen3.6-27B (eos 248046 / bos 248044 / pad 248055). Q8_0 is ~29 GB of weights; KV is only ~2 GiB at 32k because 48 of the 64 layers are gated-delta-net and keep a fixed recurrent state instead of a growing cache",
    // v8.43.0 - EXR masters (Aug 10, 2026)
    "FEAT: opt-in 16-bit EXR master delivery for every mode — new output kind `exr-frames`. Every pinned template (allowlist v19) carries a RadianceSaveEXR sink titled exr_output (16-bit half, ZIP, linearised on write); the patcher REMOVES it for legacy jobs (then the one sanctioned structural edit; the deep loader swap and NM1 D23's drop_silent_audio have since joined it) and REQUIRES it when exr-frames is requested",
    "FEAT: exr-frames delivery convention — frames[0] = preview mp4, frames[1..] = the EXR sequence in filename order; EXR count MUST equal billed frames (fail closed); manifest colour_encoding = linear-rec709 (legacy single-artefact jobs keep linear-HDR-from-LogC3 byte-for-byte)",
    "NOTE: legacy `exr-sequence` output kind is UNCHANGED (single H.264) — deployed helpers keep working without modification",
    // v8.42.0 - Operator-loadable moderation lists + verdict on completion (Jul 31, 2026)
    "FEAT: MODERATION_LIST_FILE (sha256:/pdq: entries) installs a genuine Loaded snapshot at startup — unlisted content can now CLEAR through /v1/moderate/frames; MODERATION_OWNHASH_FILE adds the definitive re-upload halt (block-only: it cannot clear); MODERATION_PDQ_MAX_DISTANCE tunes the near-match threshold (default 31, >256 or unparseable = boot-fatal; empty = unset)",
    "FEAT: broken list files DEGRADE fail-closed, never kill the node — ERROR log + 'moderation list degraded' /health issue + moderation_holds_total movement; #!allow-empty is the only legal empty list and only as the sole non-comment line",
    "FEAT: transcode_complete carries top-level moderation {verdict, reason} (omitted when no verdict); hold codes CONTENT_BLOCKED/CONTENT_FLAGGED/MODERATION_UNAVAILABLE documented in WEBSOCKET_API_SDK_GUIDE.md",
    "BREAKING: blocked-verdict reason value renamed \"csam-match\" -> \"hash-list-match\" (opaque display string; nothing should branch on it)",
    "FEAT: /v1/moderate nest body limit named at 20 MB — the counterpart of PART-A §3.2's 200-keyframes-per-POST batching; blocked verdicts are sticky across batches (set_if_not_downgrade), pinned by test",
    // v8.41.0 - CrossView novel-view mode (Jul 30, 2026)
    "FEAT: ltx-crossview-hdr template (allowlist v17) — novel view synthesis of a control clip via Cseti CrossView-Warp IC-LoRA (Apache-2.0) + DepthAnything v2 Small (Apache; Large is CC-BY-NC and must NOT be shipped). Single pass at the picked resolution; chain the upscale mode for 2x",
    "FEAT: optional `azimuth`/`elevation`/`distance` on ltx_generate, patched by class onto CrossViewWarp; ranges [-65,65]/[-25,40]/[0.5,2.0] (trained yellow-zone envelope); absent = pinned mild pose (20/0/1.0); REJECTED on templates with no camera node",
    "FEAT: `Frame Count` titled patch handle — one INT feeds both VHS frame_load_cap and the latent length, so billed == loaded == rendered by construction",
    // v8.40.0 - IC-LoRA guide strength (Jul 28, 2026)
    "FEAT: optional `strength` on ltx_generate — overrides LTXAddVideoICLoRAGuide.strength ((0,1]; the pinned graphs carry 1.0 = maximum source adherence). Lowering it hands the prompt authority over the source, which is what object edits (recolour/replace) need. Patched by CLASS so the retitled ingredients guide is covered; absent = pinned constant, wire and output byte-identical to v8.39.x",
    "GUARD: a strength sent for a template with no IC-LoRA guide node (t2v/i2v/flf2v/iclora/upscale) is REJECTED at validation — a paid render must never bill with its one requested knob silently ignored",
    // v8.39.1 - LTX panic safety (Jul 25, 2026)
    "FIX: a panic in the LTX generation core no longer strands session escrow — the core runs under catch_unwind and every exit funnels through the single-exit cleanup, forfeiting the clip's pending proof",
    "FIX: a caught panic now sends a terminal GENERATION_FAILED frame instead of leaving the client waiting for LTX_JOB_TIMEOUT_SECS",
    "SCOPE: panic-induced stranding only — SIGKILL/OOM/SIGTERM/restart lose in-memory pending state and are NOT covered",
    // v8.39.3 - honest settlement logging (Jul 26, 2026)
    "FIX: settlement no longer logs \"❌ Job N has NO TRACKER — payment calculation may be affected!\" on every successful LTX render. job_trackers counts LLM INFERENCE tokens; an LTX session legitimately never appears there because it claims tokens via submitProofOfWork, and completeSessionJob(jobId, conversationCID) takes no token count — so payment was never affected. The manager now records which jobs settled via an LTX proof and logs the three cases distinctly: LLM-tracked, LTX-proof-settled (info/debug), and genuinely-nothing-billed (warn)",
    // v8.39.2 - OQ-L24 wedged-client write bound (Jul 25, 2026)
    "FIX: OQ-L24 — every LTX WebSocket write is now BOUNDED (LTX_WS_WRITE_TIMEOUT_SECS, default 300s). A client that held the socket open but stopped reading TCP parked the write for ever, filling the 32-slot progress channel so the generation core could never return: the VRAM permit was never released and the pending proof never forfeited, stranding session escrow until the user paid a triggerSessionTimeout reclaim. No panic required, fully client-triggered",
    "FIX: the accept-path ack write is bounded too — it runs after the permit and pending mark are taken but BEFORE the task is spawned, so parking there leaked the permit with no owner (MAX_CONCURRENT_GENERATIONS defaults to 1, disabling LTX until restart); a gone client now forfeits the pending, drops the task and takes the settlement path",
    // v8.39.0 - FC1.6 vault-session auth + /v1/health alias (Jul 23, 2026)
    "FEAT: POST /v1/session-auth — backend-signed FC1-SESSION-AUTH digest pre-authorises a delegated client address for a vault-paid session (scheme fc1-session-auth-v1)",
    "FEAT: WS session gate admits the on-chain depositor OR the pre-authorised client for vault-paid sessions",
    "FEAT: GET /v1/health alias of /health — SDK browser builds probe /v1/health; hosts without the alias read as unreachable to browser clients",
    // v8.34.0 - LTX Duration + fps correction (Jul 3, 2026)
    "FEAT: User-selectable LTX clip duration 5..=15s — frames = fps·secs + 1 (allow-list bundle v5)",
    "FEAT: Corrected advertised fps to LTX 2.3 native rates [24,25,48,50] (dropped never-supported 30, added 48/50)",
    "FEAT: bounds.frames widened to {121,751}; new validate_duration enforces exact whole seconds in range",
    "FEAT: Patcher drives the pinned graphs' existing Duration handle so rendered length == billed frames (no template/hash change)",
    "BUNDLE: allowListVersion 4 -> 5; bundleHash moves; the three templateHashes are UNCHANGED",
    // v8.29.0 - Qwen3.6-35B-A3B Support (May 21, 2026)
    "FEAT: llama-cpp-2 bumped 0.1.122 -> 0.1.146 — adds qwen35moe (Qwen3.6-35B-A3B) architecture support",
    "BUILD: pinned llama-cpp-2 =0.1.146 in Cargo.toml (Cargo.lock is gitignored)",
    "BUILD: Dockerfile.production base -> nvidia/cuda:13.0.0-runtime (matches NCCL 2.27+cuda13; libnccl2 from base image)",
    "BUILD: build.rs emits cargo:rustc-link-lib=nccl — upstream llama-cpp-sys-2 0.1.146 omits it though bundled llama.cpp now calls ncclCommInitAll/ncclAllReduce",
    "DEPLOY: WSL2 single-GPU hosts require NCCL_CUMEM_ENABLE=0 + shm_size/ipc:host in docker-compose (cuMem VMM unsupported under WSL2 GPU passthrough)",
    "DEVCONTAINER: .devcontainer/Dockerfile now installs rzup + cargo-risczero for --features real-ezkl builds",
    // v8.28.0 - HLS Pass-Through (Apr 11, 2026)
    "FEAT: VideoFormat.hls and VideoFormat.hls_time fields for HLS adaptive bitrate streaming",
    "FEAT: previewPercent request field for per-segment encryption boundary",
    "FEAT: submit_transcode() conditionally includes preview_percent query param",
    // v8.27.2 - Default Real Proofs (Apr 3, 2026)
    "BREAKING: real-ezkl feature now included in default features — cargo build --release produces real STARK proofs",
    "BREAKING: Mock proofs require explicit opt-in via --no-default-features --features inference",
    // v8.27.1 - Checkpoint Lock Contention Fix (Mar 27, 2026)
    "FIX: publish_checkpoint() no longer holds write lock during S5 uploads",
    "FIX: set_recovery_public_key() no longer blocked by concurrent checkpoint uploads",
    "FIX: session_init_ack timeout during orchestration synthesise phase resolved",
    // v8.27.0 - Sidecar Capacity Integration (Mar 22, 2026)
    "FEAT: Real sidecar status via GET /status — replaces local atomic counter",
    "FEAT: CachedSidecarStatus with 2s TTL and stale-on-error fallback",
    "FEAT: /v1/transcode/capacity returns queued_jobs from sidecar",
    "FEAT: MAX_CONCURRENT_TRANSCODES moved to sidecar env (docker-compose)",
    "BREAKING: Removed TranscodeSlotGuard, try_acquire/release_transcode_slot, has_transcode_capacity",
    // v8.26.4 - Transcode Capacity Reporting (Mar 21, 2026)
    "FEAT: GET /v1/transcode/capacity endpoint for SDK host selection and load balancing",
    "FEAT: TRANSCODE_CAPACITY_FULL error code when all NVENC slots in use (WS + HTTP)",
    "FEAT: MAX_CONCURRENT_TRANSCODES env var (default 3) for GPU session limit",
    "FEAT: RAII TranscodeSlotGuard ensures slot release on task completion, error, or panic",
    // v8.26.3 - Trim Percent Passthrough (Mar 21, 2026)
    "FEAT: VideoFormat.trim_percent field passes through to transcoder sidecar for preview trimming",
    // v8.26.2 - Encrypted Transcode Source (Mar 21, 2026)
    "FIX: S5 bridge /api/locations/:hash now uses Host header instead of hardcoded localhost",
    "FEAT: S5 bridge GET /s5/download/:hash route for raw base64url hash blob download",
    // v8.26.1 - Proof Pipeline Wired (Mar 19, 2026)
    "FEAT: proofTreeCID and proofTreeRootHash populated in transcode_complete when jobId provided",
    "FEAT: STARK proof generated, Merkle tree built and uploaded to S5 on transcode completion",
    // v8.26.0 - Transcoding Trustless Verification (Mar 19, 2026)
    "FEAT: Quality metrics (PSNR/SSIM) parsing from ffmpeg for transcode verification",
    "FEAT: GOP-level progress tracking with estimated GOP counts in progress messages",
    "FEAT: Keccak256 Merkle tree over GOP proofs for cryptographic verification",
    "FEAT: GOP proof builder with Risc0 STARK integration (reuses 4-hash witness)",
    "FEAT: Transcoding checkpoint submission with billing token conversion",
    "FEAT: Format spec hashing for contract-compatible modelId generation",
    "FEAT: Sidecar cancel endpoint support for transcode cancellation",
    "FEAT: isEncrypted default changed from false to true for transcoding",
    "FEAT: transcode_complete message now includes proofTreeCID, proofTreeRootHash, qualityMetrics fields",
    "FEAT: transcode_progress message now includes gopInfo when duration is known",
    // v8.25.0 - Transcoder Sidecar Integration (Mar 19, 2026)
    "FEAT: Transcoder sidecar integration for video/audio transcoding via REST API",
    "FEAT: TranscoderClient with JWT auth, submit/poll, health check",
    "FEAT: Transcoding billing (duration × resolution × codec × encryption factors)",
    "FEAT: Per-session transcoding rate limiter (default 3 per 5-min window)",
    "FEAT: WebSocket transcode handler with background progress streaming via mpsc + tokio::select!",
    "FEAT: POST /v1/transcode and GET /v1/transcode/:task_id HTTP endpoints",
    "FEAT: Docker transcoder-sidecar service in docker-compose.prod.yml",
    "FEAT: TRANSCODER_ENDPOINT and FABSTIR_TRANSCODER_JWT env vars (pre-shared JWT token)",
    // v8.24.0 - Sequential Transaction Queue (Mar 11, 2026)
    "FEAT: Per-chain FIFO transaction queue prevents nonce collisions across checkpoint/settlement/registration",
    "FEAT: Automatic nonce retry with exponential backoff for transient nonce errors",
    "FEAT: CheckpointManager now uses enqueue_transaction instead of send_transaction (3 call sites migrated)",
    "FIX: Removed manual nonce retry in complete_session_job — queue handles it automatically",
    // v8.23.0 - UTF-8 Byte Buffering (Mar 10, 2026)
    "FIX: Multi-byte UTF-8 characters split across BPE tokens no longer vanish from output",
    "FIX: Generation loop uses token_to_bytes + byte buffer instead of token_to_str",
    "FIX: MAX_CONSECUTIVE_INVALID now enforced — breaks generation after 10 invalid UTF-8 bytes",
    // v8.22.5 - Encrypted multi-turn conversation context (Mar 6, 2026)
    "FIX: Encrypted WebSocket sessions now maintain server-side conversation history for proper multi-turn formatting",
    "FIX: GLM-4 (and other models) no longer see conversation history as a single user message",
    "FIX: extract_latest_user_message() strips SDK's inline history when session context is available",
    // v8.22.4 - Disable GLM-4 auto /think injection (Mar 1, 2026)
    "FIX: Removed auto /think injection on GLM-4 — caused degenerate meta-reasoning loops on multi-turn",
    // v8.22.3 - GLM-4 <|endoftext|> stop token (Mar 1, 2026)
    "FIX: Added <|endoftext|> (EOS) to GLM-4 stop tokens — matches Ollama template",
    "FIX: Sampler reset uses contains() for robust thinking close tag detection",
    // v8.22.1 - Sampler Reset After Thinking (Mar 1, 2026)
    "FIX: Sampler penalties reset after </think> block — prevents thinking tokens from poisoning answer generation",
    // v8.22.0 - GLM-4 System Prompt Fix (Mar 1, 2026)
    "FIX: GLM-4 default system prompt simplified — removed RAG instruction that caused hallucinated 'reference material'",
    // v8.21.5 - Sampler Chain Persistence (Mar 1, 2026)
    "FIX: Sampler chain now persists across tokens — penalties actually apply",
    // v8.21.3 - Configurable Penalties (Feb 28, 2026)
    "FEAT: REPEAT_PENALTY env var for configurable repeat penalty (default: 1.1)",
    "FEAT: FREQUENCY_PENALTY env var for frequency-based token penalty (default: 0.0)",
    "FEAT: PRESENCE_PENALTY env var for presence-based token penalty (default: 0.0)",
    "FEAT: PENALTY_LAST_N env var for penalty lookback window (default: 256)",
    // v8.21.2 - Think-tag normalize (Feb 28, 2026)
    "FIX: <thought> special token normalized to <think> for consistent thinking tags",
    // v8.21.1 - Think-tag passthrough (Feb 28, 2026)
    "FIX: Special tokens (e.g. <think>) now rendered in output (Special::Tokenize instead of Special::Plaintext)",
    // v8.21.0 - Context Usage Reporting (Feb 28, 2026)
    "FEAT: HTTP inference responses now include 'usage' object with prompt_tokens, completion_tokens, total_tokens, context_window_size",
    "FEAT: WebSocket stream_end messages now include 'usage' and 'finish_reason' fields",
    "FIX: finish_reason now correctly returns 'length' when max_tokens is hit (was always 'stop')",
    "FEAT: TOKEN_LIMIT_EXCEEDED structured error when prompt exceeds context window",
    // v8.20.1 - Content Fetch PDF Fix (Feb 27, 2026)
    "FIX: Content fetcher no longer panics on PDF/binary URLs (was crashing on arxiv.org PDFs)",
    "FIX: Binary URL detection skips .pdf, .zip, image, video, audio URLs before fetching",
    "FIX: Content-Type header check filters application/pdf, image/*, video/*, audio/*",
    "FIX: Body content sniff detects %PDF prefix as fallback for incorrect Content-Type headers",
    "FIX: truncate_content() now uses char-boundary-safe slicing (prevents panic on multi-byte data)",
    // v8.20.0 - Per-Model Token Pricing (Phase 18, Feb 26, 2026)
    "BREAKING: setTokenPricing(address,uint256) removed — use setModelTokenPricing(bytes32,address,uint256)",
    "FEAT: Per-model per-token pricing via setModelTokenPricing after registerNode()",
    "FEAT: Pricing set for each model × each token (native + USDC) in a loop",
    "FEAT: clearModelTokenPricing(bytes32,address) added to ABI for price removal",
    "FEAT: ModelTokenPricingUpdated event replaces TokenPricingUpdated (adds modelId field)",
    "CONTRACT: getNodePricing, updatePricingNative, updatePricingStable removed from ABI",
    // v8.19.1 - True Token-by-Token Streaming (Feb 25, 2026)
    "FEAT: Tokens now stream to client as generated (no more batch-then-deliver delay)",
    "FEAT: spawn_blocking + Handle::block_on for !Send llama-cpp inference on blocking thread pool",
    "FEAT: token_sender field on InferenceRequest for per-token channel delivery",
    "FEAT: Removed 10ms artificial streaming delay — tokens arrive at generation speed",
    "PERF: stream_cancel now stops actual GPU generation, not just delivery",
    // v8.19.0 - Stream Cancellation (Feb 25, 2026)
    "FEAT: Node handles stream_cancel WebSocket message to stop inference mid-stream",
    "FEAT: Cancel flag (AtomicBool) checked between tokens in generation loop",
    "FEAT: tokio::select! in streaming loops enables concurrent cancel detection",
    "FEAT: stream_end messages now include 'reason' (complete/cancelled/error) and 'tokens_used' fields",
    "FEAT: WebSocket socket split (sender/receiver) for concurrent read/write",
    // v8.18.0 - setTokenPricing After Registration (Feb 24, 2026)
    "FEAT: Node now calls setTokenPricing(USDC, price) after registerNode() (F202614977)",
    "FEAT: TOKEN_PRICING_USDC env var for custom USDC pricing (default: 10,000 = $10/million)",
    "FEAT: get_token_pricing_usdc() helper with env var + range validation + fallback",
    "FEAT: ABI updated with setTokenPricing, customTokenPricing, TokenPricingUpdated",
    "CONTRACT: NodeRegistry getNodePricing() now reverts for ERC20 without setTokenPricing",
    // v8.17.6 - GLM-4 RAG Context-Aware System Prompt (Feb 23, 2026)
    "FIX: GLM-4 default system prompt now instructs model to use provided reference material, search results, and document excerpts",
    "FIX: GLM-4 no longer claims 'I don't have access to external databases' when RAG context is in user message",
    "FEAT: GLM-4 auto-injected system prompt now includes current date (matching Harmony pattern)",
    // v8.17.5 - Dispute Window Fix (Feb 23, 2026)
    "FIX: Error string matching broadened from 'Must wait dispute window' to 'dispute window' (catches old and new contract)",
    "FIX: Dispute window now queried from contract disputeWindow() at startup (was hardcoded 30s)",
    "FIX: 5s safety buffer added to dispute window wait (accounts for block confirmation delay)",
    // v8.17.4 - New JobMarketplace Proxy (Feb 22, 2026)
    "CONTRACT: JobMarketplace proxy changed to 0xD067719Ee4c514B5735d1aC0FfB46FECf2A9adA4 (fresh proxy deployment)",
    "CONTRACT: Old proxy 0x95132177F964FF053C1E874b53CF74d819618E06 deprecated (de-authorized)",
    "CONTRACT: Error string shortened: 'Only host can submit proof' -> 'Not host'",
    // v8.17.3 - GLM-4 Default Thinking + Off Skip Injection (Feb 18, 2026)
    "FEAT: GLM-4 Default mode now injects /think (thinking ON, matching centralised platforms)",
    "FIX: GLM-4 Off mode skips injection instead of /no_think (natural non-thinking, ~483 tokens)",
    // v8.17.2 - Thinking "Off" Conciseness Directive (Feb 18, 2026)
    "FIX: Thinking=disabled now injects conciseness directive for noticeably shorter responses on Harmony",
    // v8.17.1 - Thinking Injection Bugfix (Feb 18, 2026)
    "FIX: Thinking injection no longer destroys default system prompt on first message",
    "FIX: Empty-string DEFAULT_THINKING_MODE env var treated as unset (no injection)",
    "FIX: Post-processing replaces Reasoning level in formatted output, preserving Valid channels",
    // v8.17.0 - Thinking/Reasoning Mode (Feb 17, 2026)
    "FEAT: Per-request thinking/reasoning mode via 'thinking' field (enabled, disabled, low, medium, high)",
    "FEAT: Harmony template: maps thinking mode to Reasoning: none/low/medium/high in system prompt",
    "FEAT: GLM-4 template: maps thinking mode to /think or /no_think prefix on user message",
    "FEAT: DEFAULT_THINKING_MODE env var for global default thinking mode",
    "FEAT: Respects user-provided Reasoning: directive in system messages (no override)",
    // v8.16.1 - Auto-Route Image Intent (Feb 16, 2026)
    "FEAT: Node-side image intent detection (AUTO_IMAGE_ROUTING env var, default OFF)",
    "FEAT: Conservative keyword matching for generate/create/make/draw/paint/sketch/illustrate",
    "FEAT: Auto-routes detected image prompts to diffusion sidecar when available",
    "FEAT: Falls through to normal inference if diffusion sidecar unavailable",
    // v8.16.0 - Image Generation (Feb 14, 2026)
    "FEAT: Text-to-image generation via SGLang Diffusion sidecar (FLUX.2 Klein 4B)",
    "FEAT: DiffusionClient with OpenAI-compatible /v1/images/generations API",
    "FEAT: Three-layer content safety pipeline (keyword blocklist, LLM prompt classifier, VLM output classifier)",
    "FEAT: POST /v1/images/generate HTTP endpoint for image generation",
    "FEAT: WebSocket ImageGeneration/ImageGenerationResult message types",
    "FEAT: Image generation billing (megapixel-steps formula with model multiplier)",
    "FEAT: ImageContentHashes for SHA-256 proof witness binding",
    "FEAT: ImageGenerationRateLimiter with sliding window rate limiting",
    "FEAT: SafetyAttestation with cryptographic safety proof hashes",
    "FEAT: DIFFUSION_ENDPOINT and DIFFUSION_MODEL_NAME env vars for sidecar configuration",
    "FEAT: Docker diffusion-sidecar service in docker-compose.prod.yml",
    // v8.15.5 - Session Re-init Fix (Feb 13, 2026)
    "FIX: Second encrypted_session_init no longer wipes uploaded vectors and conversation history",
    "FEAT: New ensure_session_exists_with_chain() preserves existing session state on re-init",
    // v8.15.4 - WebSocket Vision Pre-Processing (Feb 8, 2026)
    "FEAT: WebSocket encrypted messages now route images to VLM sidecar for OCR + visual description",
    "FEAT: Dual OCR+describe pipeline: text extraction (4096 tokens) + brief visual description (100 tokens)",
    "FEAT: Prompt augmented with [Image Analysis]...[/Image Analysis] context before main LLM",
    "FEAT: Plaintext inference path also supports image routing to VLM sidecar",
    // v8.15.3 - VLM Vision Sidecar (Feb 8, 2026)
    "FEAT: Optional VLM sidecar (Qwen3-VL via llama-server) for high-quality OCR and image description",
    "FEAT: VLM_ENDPOINT and VLM_MODEL_NAME env vars for sidecar configuration",
    "FEAT: Automatic ONNX fallback when VLM unavailable or fails",
    "FEAT: Response model field now dynamic based on provider (VLM name or paddleocr/florence-2)",
    "FEAT: OcrResponse::new() and DescribeImageResponse::new() accept model parameter",
    // v8.15.2 - Repeat Penalty Window Fix (Feb 7, 2026)
    "FIX: Repeat penalty window increased from 64 to 256 tokens to prevent long repetition loops",
    "FIX: Models no longer get stuck in repeating patterns that exceed 64-token lookback",
    // v8.15.1 - KV Cache Quantization (Feb 7, 2026)
    "FEAT: KV cache quantization via KV_CACHE_TYPE env var (q8_0, q4_0, f16, bf16, f32)",
    "FEAT: EngineConfig gains kv_cache_type_k/v fields (Option<String>, default None)",
    // v8.15.0 - Model-Agnostic Inference Pipeline (Feb 7, 2026)
    "FEAT: GLM-4 chat template support (MODEL_CHAT_TEMPLATE=glm4)",
    "FEAT: Per-template stop tokens replace hardcoded Harmony token ID 200002",
    "FEAT: min_p sampler field added to InferenceRequest (default 0.0 = disabled)",
    "FEAT: Sampler chain now uses dist() for probabilistic sampling when temp > 0",
    "FEAT: MODEL_STOP_TOKENS env var for custom stop token override",
    "FEAT: repeat_penalty now wired into sampler chain (was ignored before)",
    // v8.14.1 - Dynamic Model Registry + submitProofOfWork Fix (Feb 5, 2026)
    "FIX: submitProofOfWork now uses 5 params (signature removed per Feb 4 contract update)",
    "FIX: Removed hardcoded ApprovedModels struct - now fully dynamic from contract",
    "FIX: validate_models_for_registration() queries ModelRegistry contract at startup",
    "FEAT: Any model registered on-chain works automatically without code changes",
    "FEAT: GPT-OSS-20B and future models supported without hardcoding",
    // v8.14.0 - Model Validation (Feb 5, 2026)
    "FEAT: Model validation enforces host authorization at startup (REQUIRE_MODEL_VALIDATION=true)",
    "FEAT: Dynamic model discovery from ModelRegistry contract (no hardcoded model list)",
    "FEAT: SHA256 hash verification of model files against on-chain hash",
    "FEAT: Host authorization caching for performance (nodeSupportsModel queries)",
    "FEAT: Node refuses to start if MODEL_PATH not authorized for host",
    "FEAT: Feature flag REQUIRE_MODEL_VALIDATION (default: false) for gradual rollout",
    // v8.13.0 - AUDIT Pre-Report Remediation (Feb 1, 2026)
    "BREAKING: Proof signatures now include modelId as 4th parameter (AUDIT-F4)",
    "BREAKING: Signature format changed from 84 bytes to 116 bytes",
    "FEAT: Node queries sessionModel(sessionId) from JobMarketplace before signing",
    "FEAT: Prevents cross-model replay attacks (cheap model proof on premium model)",
    "FEAT: For non-model sessions: modelId = bytes32(0)",
    "CONTRACT: Using remediated contracts at 0xD067719Ee4c514B5735d1aC0FfB46FECf2A9adA4 (JobMarketplace)",
    "CONTRACT: Using remediated contracts at 0xE8DCa89e1588bbbdc4F7D5F78263632B35401B31 (ProofSystem)",
    "SECURITY: Implements AUDIT-F4 recommendation from pre-report security audit",
    // v8.12.6 - Settlement Race Condition Fix (Jan 25, 2026)
    "FIX: Settlement now waits for in-flight proof submissions to complete before proceeding",
    "FIX: Prevents 'Session not active' errors when WebSocket disconnects during proof generation",
    "FEAT: Added ProofSubmissionCache for S5 propagation delay handling",
    "FEAT: Added submission_started_at field to JobTokenTracker for timeout calculation",
    "FEAT: Settlement polls for up to 120s waiting for submission_in_progress to become false",
    // v8.12.5 - S5 Portal Migration (Jan 23, 2026)
    "CONFIG: Default S5 portal changed from s5.vup.cx to s5.platformlessai.ai",
    "CONFIG: S5 storage backend now uses Sia decentralized storage",
    "CONFIG: Updated default P2P peers to node.sfive.net, s5.garden, s5.vup.cx",
    "DEPLOY: Existing hosts must restart S5 bridge to use new portal",
    // v8.12.4 - deltaCID On-Chain Support (Jan 14, 2026)
    "FEAT: submitProofOfWork now includes 6th parameter: deltaCID",
    "FEAT: deltaCID stored on-chain for decentralized checkpoint recovery",
    "FEAT: ProofSubmitted event now emits deltaCID for SDK querying",
    "BREAKING: Contract ABI change - 6th string parameter added to submitProofOfWork",
    // v8.12.3 - Production Cleanup (Jan 13, 2026)
    "CLEANUP: Removed verbose debug logging from session_init (no more raw JSON in logs)",
    "PRIVACY: Session init no longer logs potentially sensitive decrypted payload data",
    // v8.12.2 - Crypto Params Fix (Jan 13, 2026)
    "FIX: ECDH key derivation now matches SDK spec - sha256(x_coordinate) before HKDF",
    "FIX: SDK can now decrypt encrypted checkpoint deltas (Poly1305 auth succeeds)",
    "CRYPTO: shared_secret = sha256(ecdh_result.x_coordinate) [was: raw x_coordinate]",
    "TEST: Added test_sdk_compatible_key_derivation() to verify crypto compatibility",
    // v8.12.1 - Checkpoint Bug Fixes (Jan 13, 2026)
    "FIX: Checkpoint messages now properly parsed from Harmony format (no more raw tags)",
    "FIX: recoveryPublicKey from session init now properly wired to checkpoint encryption",
    "FEAT: New harmony.rs module parses Harmony-formatted prompts into clean messages",
    "FEAT: extract_last_user_message() extracts just the last user message for checkpoints",
    // v8.12.0 - Encrypted Checkpoint Deltas (Jan 13, 2026)
    "FEAT: Checkpoint deltas can now be encrypted using user's recovery public key",
    "FEAT: ECDH key exchange with ephemeral keypairs for forward secrecy",
    "FEAT: XChaCha20-Poly1305 authenticated encryption for checkpoint content",
    "FEAT: Session init accepts optional recoveryPublicKey from SDK v1.8.7+",
    "FEAT: CheckpointEntry has optional 'encrypted' marker for SDK detection",
    "FEAT: Backward compatible - plaintext deltas when no recovery key provided",
    "PRIVACY: Only user with matching private key can decrypt checkpoint content",
    // v8.11.12 - Unified S5 Deployment (Jan 12, 2026)
    "DEPLOY: New unified docker-compose.prod.yml includes S5 bridge + Rust node",
    "DEPLOY: S5 bridge now starts automatically with docker-compose up",
    "DEPLOY: Rust node uses ENHANCED_S5_URL=http://s5-bridge:5522 (Docker networking)",
    "DEPLOY: Tarball now includes services/s5-bridge/ directory",
    "DEPLOY: New .env.prod.example with all required configuration",
    // v8.11.11 - S5 Backend Init Logging (Jan 12, 2026)
    "CRITICAL FIX: Node now logs which S5 backend is used on startup with [S5-INIT] prefix",
    "CRITICAL FIX: Shows warning if MockS5Backend is used (uploads won't reach network!)",
    "CRITICAL FIX: Shows ENHANCED_S5_URL env var value when using EnhancedS5Backend",
    "CRITICAL FIX: MockS5Backend::put() now logs warning for each upload that won't reach network",
    "DEBUG: Startup clearly shows: 'Using EnhancedS5Backend' or 'Using MockS5Backend'",
    // v8.11.10 - S5 Debug Logging (Jan 12, 2026)
    "DEBUG: Added comprehensive S5 upload logging with [S5-UPLOAD], [S5-RUST], [S5-HTTP] prefixes",
    "DEBUG: S5 bridge now logs portal account status, request IDs, and upload duration",
    "DEBUG: Rust node logs CID length, networkUploaded flag, and bridge debug info",
    "FIX: S5 bridge returns HTTP 503 if no portal accounts configured (prevents silent failures)",
    "FIX: S5 bridge startup now clearly logs whether uploads will go to S5 network",
    // v8.11.9 - BlobIdentifier CID Format (Jan 12, 2026)
    "BREAKING: CIDs now use BlobIdentifier format (58-70 chars) instead of raw hash (53 chars)",
    "FIX: S5 bridge uses BlobIdentifier class with file size for portal compatibility",
    "FIX: MockS5Backend generates BlobIdentifier CIDs (prefix + multihash + hash + size)",
    "FIX: is_valid_s5_cid() now accepts 58-70 char BlobIdentifier format",
    "FIX: Old 53-char raw hash format is DEPRECATED - S5 portals reject it",
    // v8.11.8 - S5 Advanced API CID Fix (Jan 12, 2026)
    "FIX: S5 bridge now uses Advanced API (FS5Advanced.pathToCID + formatCID) for proper CIDs",
    "FIX: MockS5Backend generates S5 CID format (blake3 + base32 = 53 chars) for testing",
    "FIX: Rust node reads 'cid' field from S5 bridge response (no more manual CID formatting)",
    "FIX: Removed all IPFS format (bafkrei/bafybei) references - S5 uses simpler raw base32 format",
    // v8.11.7 - CID Format Fix (Jan 12, 2026)
    "FIX: deltaCid now returns proper S5 CID format (53 chars: b + 52 base32) instead of raw hex hash",
    "FIX: S5 uses blake3 hashing (NOT sha256) with raw base32 encoding (NOT IPFS CID structure)",
    "FIX: CID format is 'b' prefix + 52 lowercase base32 chars = 53 total characters",
    "FIX: IMPORTANT - S5 does NOT use IPFS format (bafkrei/bafybei are WRONG for S5)",
    "DEBUG: Added tracing logs to EnhancedS5Backend::put() and put_file() for debugging",
    // v8.11.6 - S5 Storage Cleanup (Jan 12, 2026)
    "CLEANUP: Removed RealS5Backend (~285 lines) - redundant with EnhancedS5Backend",
    "CLEANUP: Removed S5Storage impl from EnhancedS5Client (~82 lines) - all usage goes through EnhancedS5Backend",
    "CLEANUP: Removed S5ClientConfig struct - only used by deleted RealS5Backend",
    "CLEANUP: Removed S5Backend::Real variant - not used in production",
    "ARCH: Now only two S5Storage implementations: MockS5Backend (testing) and EnhancedS5Backend (production)",
    // v8.11.5 - Real S5 CID Format (Jan 11, 2026)
    "FIX: deltaCid now returns real S5 CID from bridge (53 char base32 format) instead of fake hex hash",
    "FIX: S5 put_file() now returns the actual CID from the S5 bridge response",
    // v8.11.4 - Dead Code Cleanup (Jan 11, 2026)
    "CLEANUP: Removed ~850 lines of dead code from http_server.rs",
    "CLEANUP: http_server.rs now only contains AppState struct",
    "CLEANUP: All HTTP handlers consolidated in server.rs",
    // v8.11.1 - HTTP Checkpoint Endpoint (Jan 11, 2026)
    "FEAT: Added GET /v1/checkpoints/{session_id} HTTP endpoint",
    "FEAT: SDK can now retrieve checkpoint index without direct S5 access",
    "FEAT: CheckpointManager accessor methods for host_address and s5_storage",
    // v8.11.0 - Checkpoint Publishing for Conversation Recovery (Jan 11, 2026)
    "FEAT: Checkpoint publishing to S5 for SDK conversation recovery",
    "FEAT: Signed checkpoint deltas with EIP-191 signatures",
    "FEAT: Checkpoint index with session metadata and proof hashes",
    "FEAT: Session resumption from existing S5 checkpoint data",
    "FEAT: TTL-based cleanup policy (7 days completed, 30 days timeout, immediate cancelled)",
    "FEAT: Streaming partial response support in checkpoints",
    "FEAT: JSON keys alphabetically sorted for SDK signature verification",
    // v8.10.5 - Remove Sensitive Logs (Jan 10, 2026)
    "PRIVACY: Removed logging of decrypted message content",
    "PRIVACY: Removed verbose diagnostic eprintln! statements from inference engine",
    "PRIVACY: Log only message lengths, not content",
    // v8.10.3 - Session Store Fix (Jan 10, 2026)
    "FIX: Sessions now created in session_store during session_init and encrypted_session_init",
    "FIX: Resolves 'Session X not found for search' errors in searchVectors and other RAG operations",
    // v8.10.2 - Security Audit Remediation (Jan 9, 2026)
    "CONTRACT: JobMarketplace proxy address changed to 0x3CaCbf3f448B420918A93a88706B26Ab27a3523E",
    "CONTRACT: Clean slate deployment for security audit compliance",
    // v8.10.1 - Incremental Content Hash
    "FIX: Intermediate checkpoints now use partial response hash (not placeholders)",
    "FEAT: All checkpoints use real content hashes during streaming",
    // v8.10.0 - Content Hash Binding
    "FEAT: Proof witness now includes real SHA256 hash of prompt (input_hash)",
    "FEAT: Proof witness now includes real SHA256 hash of response (output_hash)",
    "FEAT: Response tokens accumulated during streaming for final hash computation",
    "FEAT: Backward compatible - falls back to placeholder hashes if content hashes unavailable",
    "FEAT: Logs indicate whether real or placeholder hashes used in proof generation",
    // v8.9.1 - EIP-191 Fix
    "FIX: Proof signatures now use EIP-191 personal_sign prefix (\\x19Ethereum Signed Message:\\n32)",
    "FIX: Signature now matches contract's ecrecover verification",
    // v8.9.0 - Security Audit Proof Signing
    "BREAKING: submitProofOfWork now requires 5th parameter: 65-byte proof signature",
    "FEAT: Proof signing for security audit compliance - prevents token manipulation",
    "FEAT: Host wallet cryptographically signs proof data before submission",
    "FEAT: Signature formula: keccak256(abi.encodePacked(proofHash, hostAddress, tokensClaimed))",
    // v8.8.0 - Content fetching
    "FEAT: Web search now fetches actual page content from URLs, not just snippets",
    "FEAT: HTML content extraction using CSS selectors (article, main, .content, etc.)",
    "FEAT: Content caching with 30-minute TTL to reduce repeated fetches",
    "FEAT: Parallel fetching of up to 3 pages with configurable timeouts",
    "FEAT: SSRF protection - blocks localhost and private IP addresses",
    "FEAT: Graceful fallback to snippets when content fetch fails",
    "FEAT: New env vars: CONTENT_FETCH_ENABLED, CONTENT_FETCH_MAX_PAGES, CONTENT_FETCH_TIMEOUT_SECS",
    // v8.7.12 - Improved search prompt
    "FIX: Stronger system prompt to use [Web Search Results] and never claim 'cannot browse'",
    "FIX: Removed 'You are ChatGPT' and 'Knowledge cutoff' which confused the model",
    "FIX: Added explicit numbered instructions for handling search results",
    // v8.7.11 - Search query extraction fix
    "FIX: Search queries now extract last user message from Harmony chat format",
    "FIX: Strips <|start|>, <|end|>, <|message|> markers before sending to search engine",
    "FIX: Web search no longer returns irrelevant results about GPT-OSS/Harmony documentation",
    // v8.7.10 - System prompt web search instructions
    "FEAT: System prompt now instructs model to use [Web Search Results] when provided",
    "FIX: Model no longer claims 'I cannot browse the web' when search results are available",
    // v8.7.9 - SDK web_search field support
    "FEAT: Node now reads web_search, max_searches, search_queries from encrypted message JSON",
    "FEAT: SDK can explicitly enable web search via web_search: true at message level",
    // v8.7.8 - Auto-detect search intent
    "FEAT: Auto-detect search intent from prompt (triggers on 'search for', 'latest', 'current', etc.)",
    "FEAT: Web search now works without SDK explicitly setting web_search=true",
    // v8.7.5 - Streaming Web Search
    "FEAT: Added web search support to streaming inference (HTTP streaming and WebSocket)",
    "FEAT: WebSocket encrypted sessions now support web_search flag",
    "FEAT: Search context is prepended to prompt before streaming begins",
    // v8.7.0 - Web Search
    "FEAT: Added host-side web search for decentralized AI inference",
    "FEAT: Added POST /v1/search endpoint for direct web search",
    "FEAT: Added web_search, max_searches, search_queries fields to InferenceRequest",
    "FEAT: Added web_search_performed, search_queries_count, search_provider to InferenceResponse",
    "FEAT: Support Brave Search API, Bing Search API, and DuckDuckGo (no API key) providers",
    "FEAT: Added TTL-based search result caching (default 15 minutes)",
    "FEAT: Added search rate limiting (configurable via SEARCH_RATE_LIMIT_PER_MINUTE)",
    "FEAT: Added WEB_SEARCH_ENABLED, BRAVE_API_KEY, BING_API_KEY environment variables",
    "FEAT: Added WebSocket message types: SearchRequest, SearchStarted, SearchResults, SearchError",
    // Previous versions
    "FEAT: Added POST /v1/ocr endpoint for OCR using PaddleOCR (CPU-only)",
    "FEAT: Added POST /v1/describe-image endpoint for image description using Florence-2 (CPU-only)",
    "FEAT: Added GET /v1/models?type=vision to list available vision models",
    "FEAT: Added OCR_MODEL_PATH and FLORENCE_MODEL_PATH environment variables",
    "FEAT: Vision models run on CPU only (no GPU VRAM competition with LLM)",
];

/// Get formatted version string for logging
pub fn get_version_string() -> String {
    format!("Fabstir LLM Node {} ({})", VERSION_NUMBER, BUILD_DATE)
}

/// Get full version info for API responses
pub fn get_version_info() -> serde_json::Value {
    serde_json::json!({
        "version": VERSION_NUMBER,
        "build": VERSION,
        "date": BUILD_DATE,
        "features": FEATURES,
        "chains": SUPPORTED_CHAINS,
        "breaking_changes": BREAKING_CHANGES,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_version_constants() {
        // v8.62.4
        assert!(FEATURES.contains(&"transcode-proof-catch-up"));
        assert!(FEATURES.contains(&"transcode-poll-grace"));
        assert!(FEATURES.contains(&"transcode-preview-estimate"));
        assert!(FEATURES.contains(&"transcode-final-wait-uncapped"));
        assert!(FEATURES.contains(&"transcode-per-output-bill"));
        // v8.63.0
        assert!(FEATURES.contains(&"session-settled-notice"));
        // v8.63.1
        assert!(FEATURES.contains(&"session-settled-rest"));
        // v8.64.0
        assert!(FEATURES.contains(&"ai-provenance-c2pa"));
        assert!(FEATURES.contains(&"ai-provenance-fingerprint"));
        assert_eq!(VERSION_MAJOR, 8);
        // v8.65.0
        assert!(FEATURES.contains(&"ltx-content-checks"));
        assert!(FEATURES.contains(&"ltx-frame-tiers"));
        assert!(FEATURES.contains(&"ltx-result-retention"));
        assert!(FEATURES.contains(&"content-free-logs"));
        assert!(FEATURES.contains(&"ltx-content-refused-code"));
        assert!(FEATURES.contains(&"ltx-check-unavailable-code"));
        assert!(FEATURES.contains(&"ltx-job-files-deleted"));
        assert!(FEATURES.contains(&"ltx-bundle-50"));
        assert!(VERSION_MINOR >= 65);
        // v8.65.1
        assert!(FEATURES.contains(&"ltx-passes-result-check-skipped"));
        // v8.65.2
        assert!(FEATURES.contains(&"web-search-explicit-no"));
        // v8.65.3
        assert!(FEATURES.contains(&"ltx-cutout-result-check-skipped"));
        // v8.65.4
        assert!(FEATURES.contains(&"ltx-own-result-inputs-cleared"));
        // v8.67.6 UKH1 D24
        assert!(FEATURES.contains(&"whole-history-every-host"));
        assert!(FEATURES.contains(&"history-view-counts"));
        // v8.67.7
        assert!(FEATURES.contains(&"max-tokens-default-context-room"));
        // v8.67.8
        assert!(FEATURES.contains(&"max-tokens-optional"));
        assert!(FEATURES.contains(&"ws-unreadable-request-error"));
        // v8.67.9
        assert!(FEATURES.contains(&"client-held-conversation"));
        assert!(FEATURES.contains(&"max-tokens-default-32768"));
        assert!(FEATURES.contains(&"ws-request-log-no-prompt"));
        // v8.67.10
        assert!(FEATURES.contains(&"chatml-think-opener"));
        assert!(FEATURES.contains(&"client-held-template-exact"));
        assert!(FEATURES.contains(&"random-seed-by-default"));
        // v8.67.11
        assert!(FEATURES.contains(&"think-opener-one-frame"));
        assert!(FEATURES.contains(&"client-seed"));
        // v8.67.12
        assert!(FEATURES.contains(&"full-range-seed"));
        assert!(FEATURES.contains(&"seeded-no-reuse"));
        assert!(VERSION_MINOR > 67 || VERSION_PATCH >= 12);
        // v8.68.0
        assert!(FEATURES.contains(&"session-history-compaction"));
        // v8.68.1
        assert!(FEATURES.contains(&"compaction-limit-on-frame"));
        // v8.73.0
        assert!(FEATURES.contains(&"web-search-in-region"));
        // v8.74.0 (CT1)
        assert!(FEATURES.contains(&"settles-after-reply"));
        // v8.75.0 (DX1)
        assert!(FEATURES.contains(&"deposit-guard"));
        // v8.77.0 (SI1)
        assert!(FEATURES.contains(&"session-state-owned"));
        // v8.78.0 (KA1)
        assert!(FEATURES.contains(&"session-history-kept-attachments"));
        // v8.79.0 (CS1): the run-time marker conversation-summary-v1 is NOT in this list
        assert!(FEATURES.contains(&"conversation-summary-request"));
        // v8.82.0 (TL1)
        assert!(FEATURES.contains(&"thinking-levels"));
        // v8.81.0 (RG1)
        assert!(FEATURES.contains(&"reload-grace"));
        assert!(!FEATURES.contains(&"session-close-grace"));
        assert!(!FEATURES.contains(&"conversation-summary-v1"));
        // v8.76.0 (HA2)
        assert!(FEATURES.contains(&"host-access-rule"));
        // v8.72.0
        assert!(FEATURES.contains(&"cancelled-turn-bills-sent"));
        assert!(FEATURES.contains(&"client-held-conversation-mark"));
        // v8.71.0 (the run-time marker tool-calling-v1 is NOT in this list: a host adds it when it offers tools)
        assert!(FEATURES.contains(&"tool-calling-capability"));
        assert!(!FEATURES.contains(&"tool-calling-v1"));
        // v8.70.0
        assert!(FEATURES.contains(&"qwen4-chat-template"));
        assert!(FEATURES.contains(&"llama-cpp-v1.1.1"));
        assert!(FEATURES.contains(&"tool-calling-unavailable-code"));
        assert!(FEATURES.contains(&"chat-marker-cleaning-hardened"));
        // v8.69.0
        assert!(FEATURES.contains(&"native-image-input"));
        assert!(FEATURES.contains(&"ws-message-limit-128mib"));
        // v8.67.5 UKH1 U13
        assert!(FEATURES.contains(&"full-read-rollback-points"));
        // v8.67.4 UKH1 U11
        assert!(FEATURES.contains(&"settled-history-release"));
        assert!(FEATURES.contains(&"session-context-reuse-capability"));
        // v8.67.3 UKH1 U10
        assert!(FEATURES.contains(&"session-context-reuse"));
        // v8.67.2 UKH1 U2c
        assert!(FEATURES.contains(&"image-input-capability"));
        assert!(FEATURES.contains(&"image-input-refused-without-vision"));
        // v8.67.1
        assert!(FEATURES.contains(&"init-ack-connection-count"));
        // v8.67.0 UKH1
        for f in [
            "llama-cpp-0.1.161",
            "llama-cpu-moe-layers",
            "llama-env-tuning",
            "llama-top-k-env",
            "proof-content-keyed",
            "region-guard",
        ] {
            assert!(FEATURES.contains(&f), "{f}");
        }
        // v8.60.7 K4
        assert!(FEATURES.contains(&"ltx-fixed-prompt"));
        assert!(FEATURES.contains(&"ltx-stored-encoding-check"));
        assert!(FEATURES.contains(&"ltx-chained-parts"));
        // v8.60.6
        assert!(FEATURES.contains(&"ltx-free-on-template-change"));
        // v8.60.5 Slow Motion
        assert!(FEATURES.contains(&"ltx-speed-field"));
        assert!(FEATURES.contains(&"ltx-frames-handle"));
        // v8.60.4 4K Refine
        assert!(FEATURES.contains(&"div64-uhd-rule"));
        assert!(FEATURES.contains(&"template-max-tokens"));
        // v8.60.3 short clips
        assert!(FEATURES.contains(&"template-min-frames"));
        // v8.60.2 reference strength
        assert!(FEATURES.contains(&"reference-strength"));
        // v8.60.1 tiled-fusion templates
        assert!(FEATURES.contains(&"tiled-fusion-seed"));
        assert!(FEATURES.contains(&"refine-hd-rule"));
        // v8.60.0 VFX Passes
        assert!(FEATURES.contains(&"vfx-passes"));
        assert!(FEATURES.contains(&"relight-sidecar"));
        // v8.59.1 NM1 D24/D25
        assert!(FEATURES.contains(&"ltx-session-visibility-wait"));
        assert!(FEATURES.contains(&"fc16-zero-depositor-guard"));
        assert!(FEATURES.contains(&"multi-chain"));
        assert!(FEATURES.contains(&"dual-pricing"));
        // v8.59.0 NM1 LTX 2.5 new modes
        assert!(FEATURES.contains(&"ltx25-alpha-gen"));
        assert!(FEATURES.contains(&"ltx25-layout-to-render"));
        assert!(FEATURES.contains(&"ltx-frame-grid"));
        assert!(FEATURES.contains(&"ltx-exact-control"));
        assert!(FEATURES.contains(&"ltx-session-model-gate"));
        assert!(FEATURES.contains(&"ltx-silent-audio-drop"));
        // v8.58.0 Phase 5 GPU CC mode from signed evidence
        assert!(FEATURES.contains(&"kbs-devtools-signed"));
        // v8.57.0 Phase 5 P5.5 streaming load
        assert!(FEATURES.contains(&"tee-streaming-container"));
        assert!(FEATURES.contains(&"tee-disk-plaintext"));
        // v8.56.0 Phase 5 P4.5 node-side bundle
        assert!(FEATURES.contains(&"tee-kbs-info-preflight"));
        assert!(FEATURES.contains(&"tee-t5t-witness-rule"));
        assert!(FEATURES.contains(&"gpu-devtools-refusal"));
        // v8.55.0 Phase 5 attested load path
        assert!(FEATURES.contains(&"tee-attested-load"));
        assert!(FEATURES.contains(&"tee-policy-schema-2"));
        assert!(FEATURES.contains(&"stop-watchdog"));
        // v8.36.0 BL4 video-edit trio (bundle v7: outpaint/edit/restore)
        assert!(FEATURES.contains(&"ltx-video-edit"));
        // v8.35.0 LTX IC-LoRA union control (bundle v6, videos on the seam)
        assert!(FEATURES.contains(&"ltx-iclora"));
        // v8.34.0 LTX duration + fps correction (bundle v5)
        assert!(FEATURES.contains(&"ltx-duration"));
        // v8.32.0 LTX M1 economics (submitProofOfWork per clip)
        assert!(FEATURES.contains(&"ltx-payout"));
        assert!(FEATURES.contains(&"ltx-proof-submit"));
        assert!(FEATURES.contains(&"ltx-deferred-settlement"));
        // v8.32.1 review hardening (atomic accept gate, delivery gates)
        assert!(FEATURES.contains(&"ltx-payout-race-hardening"));
        // v8.33.0 bundle v4 resolution ladder
        assert!(FEATURES.contains(&"ltx-resolution-ladder-4k"));
        // v8.31.0 LTX 2.3 generation sidecar (M0)
        assert!(FEATURES.contains(&"ltx-video-sidecar"));
        assert!(FEATURES.contains(&"comfyui-generation"));
        assert!(FEATURES.contains(&"hdr-exr-output"));
        assert!(FEATURES.contains(&"keyless-attestation"));
        assert!(FEATURES.contains(&"megapixel-frame-billing"));
        assert!(FEATURES.contains(&"fixed-field-commitments"));
        // v8.31.5 LTX image-to-video (M1a)
        assert!(FEATURES.contains(&"ltx-i2v"));
        assert!(FEATURES.contains(&"ltx-s5-blob-fetch"));
        assert!(FEATURES.contains(&"inputcommitment-v2"));
        assert!(FEATURES.contains(&"ltx-i2v-blobcid-fix"));
        assert!(FEATURES.contains(&"ltx-i2v-bridge-fetch"));
        assert!(FEATURES.contains(&"ltx-flf2v"));
        // v8.30.0 TEE / confidential inference (mock backend, Phase 1-4)
        assert!(FEATURES.contains(&"tee-confidential-inference"));
        assert!(FEATURES.contains(&"tee-attestation-mock"));
        assert!(FEATURES.contains(&"encrypted-model-at-rest"));
        assert!(FEATURES.contains(&"attested-dek-release"));
        assert!(FEATURES.contains(&"tmpfs-weight-decrypt"));
        assert!(FEATURES.contains(&"verify-then-load"));
        assert!(FEATURES.contains(&"model-hash-binding"));
        assert!(FEATURES.contains(&"tee-capability"));
        // v8.29.0 Qwen3.6 support
        assert!(FEATURES.contains(&"qwen35moe-architecture"));
        assert!(FEATURES.contains(&"llama-cpp-2-0-1-146"));
        assert!(FEATURES.contains(&"cuda-13-runtime"));
        assert!(FEATURES.contains(&"nccl-cumem-disable-wsl2"));
        // v8.27.1 checkpoint lock fix
        assert!(FEATURES.contains(&"checkpoint-lock-split"));
        // v8.27.0 sidecar capacity
        assert!(FEATURES.contains(&"sidecar-capacity"));
        // v8.26.4 transcode capacity
        assert!(FEATURES.contains(&"transcode-capacity"));
        // v8.26.3 trim percent passthrough
        assert!(FEATURES.contains(&"trim-percent-passthrough"));
        // v8.26.2 encrypted transcode source
        assert!(FEATURES.contains(&"encrypted-transcode-source"));
        // v8.26.1 proof pipeline wired
        assert!(FEATURES.contains(&"proof-pipeline-wired"));
        // v8.26.0 transcoder-trustless
        assert!(FEATURES.contains(&"transcoding-quality-metrics"));
        assert!(FEATURES.contains(&"transcoding-gop-proofs"));
        assert!(FEATURES.contains(&"transcoding-merkle-tree"));
        assert!(FEATURES.contains(&"transcoding-proof-checkpoints"));
        assert!(FEATURES.contains(&"transcoding-job-validation"));
        // v8.25.0 transcoder-sidecar
        assert!(FEATURES.contains(&"transcoder-sidecar"));
        assert!(FEATURES.contains(&"video-audio-transcoding"));
        assert!(FEATURES.contains(&"transcoder-rest-client"));
        assert!(FEATURES.contains(&"transcoder-billing"));
        assert!(FEATURES.contains(&"websocket-transcode-handler"));
        // NP1.3: the HTTP transcode endpoints were removed (8.66.0)
        assert!(!FEATURES.contains(&"http-transcode-endpoints"));
        assert!(!FEATURES.contains(&"auto-search-intent-detection"));
        // v8.24.0 tx-queue
        assert!(FEATURES.contains(&"tx-queue"));
        assert!(FEATURES.contains(&"nonce-collision-prevention"));
        assert!(FEATURES.contains(&"per-chain-fifo-queue"));
        // v8.23.0 utf8 byte buffering
        assert!(FEATURES.contains(&"utf8-byte-buffering"));
        assert!(FEATURES.contains(&"token-to-bytes"));
        assert!(FEATURES.contains(&"max-consecutive-invalid-check"));
        // v8.22.5 encrypted multi-turn context
        assert!(FEATURES.contains(&"encrypted-multi-turn-context"));
        assert!(FEATURES.contains(&"session-conversation-history"));
        assert!(FEATURES.contains(&"extract-latest-user-message"));
        // v8.22.3 GLM-4 endoftext stop token
        assert!(FEATURES.contains(&"glm4-endoftext-stop"));
        // v8.22.2 sampler reset thought tag fix
        assert!(FEATURES.contains(&"sampler-reset-thought-tag"));
        // v8.22.1 sampler reset after think
        assert!(FEATURES.contains(&"sampler-reset-after-think"));
        // v8.22.0 GLM-4 system prompt fix
        assert!(FEATURES.contains(&"glm4-system-prompt-fix"));
        // v8.21.5 sampler chain persistence
        assert!(FEATURES.contains(&"sampler-chain-persistence"));
        // v8.21.3 configurable penalties
        assert!(FEATURES.contains(&"configurable-penalties"));
        assert!(FEATURES.contains(&"repeat-penalty-env"));
        assert!(FEATURES.contains(&"frequency-penalty-env"));
        assert!(FEATURES.contains(&"presence-penalty-env"));
        // v8.17.4 new JobMarketplace proxy
        assert!(FEATURES.contains(&"new-jobmarketplace-proxy"));
        // v8.17.5 dispute window fix
        assert!(FEATURES.contains(&"dispute-window-fix"));
        assert!(FEATURES.contains(&"contract-dispute-window-query"));
        assert!(FEATURES.contains(&"dispute-window-buffer"));
        // v8.17.6 GLM-4 RAG context-aware system prompt
        assert!(FEATURES.contains(&"glm4-context-aware-system-prompt"));
        // v8.18.0 setTokenPricing
        assert!(FEATURES.contains(&"set-token-pricing"));
        assert!(FEATURES.contains(&"per-token-erc20-pricing"));
        assert!(FEATURES.contains(&"token-pricing-usdc-env"));
        // v8.19.0 stream-cancel
        assert!(FEATURES.contains(&"stream-cancel"));
        assert!(FEATURES.contains(&"cancel-flag-inference"));
        assert!(FEATURES.contains(&"stream-end-reason"));
        // v8.19.1 true streaming
        assert!(FEATURES.contains(&"true-streaming"));
        assert!(FEATURES.contains(&"spawn-blocking-inference"));
        // v8.20.0 per-model token pricing
        assert!(FEATURES.contains(&"model-token-pricing"));
        assert!(FEATURES.contains(&"set-model-token-pricing"));
        assert!(FEATURES.contains(&"clear-model-token-pricing"));
        assert!(FEATURES.contains(&"per-model-per-token-pricing"));
        // v8.20.1 content fetch PDF fix
        assert!(FEATURES.contains(&"binary-url-detection"));
        assert!(FEATURES.contains(&"content-type-filtering"));
        assert!(FEATURES.contains(&"safe-string-truncation"));
        // v8.21.0 context usage reporting
        assert!(FEATURES.contains(&"context-usage-reporting"));
        assert!(FEATURES.contains(&"finish-reason-length"));
        assert!(FEATURES.contains(&"token-limit-exceeded"));
        assert!(FEATURES.contains(&"stream-end-usage"));
        // v8.21.1 think-tag passthrough
        assert!(FEATURES.contains(&"think-tag-passthrough"));
        // v8.21.2 think-tag normalize
        assert!(FEATURES.contains(&"think-tag-normalize"));
        // v8.15.5 session re-init fix
        assert!(FEATURES.contains(&"session-reinit-fix"));
        // v8.15.0 model-agnostic inference features
        assert!(FEATURES.contains(&"glm4-chat-template"));
        assert!(FEATURES.contains(&"configurable-stop-tokens"));
        assert!(FEATURES.contains(&"min-p-sampling"));
        assert!(FEATURES.contains(&"model-agnostic-inference"));
        assert!(FEATURES.contains(&"per-template-stop-tokens"));
        assert!(FEATURES.contains(&"probabilistic-sampling"));
        // v8.15.1 KV cache quantization
        assert!(FEATURES.contains(&"kv-cache-quantization"));
        // v8.15.2 repeat penalty window
        assert!(FEATURES.contains(&"repeat-penalty-window-256"));
        // v8.15.3 VLM vision
        assert!(FEATURES.contains(&"vlm-vision-sidecar"));
        assert!(FEATURES.contains(&"vlm-ocr"));
        assert!(FEATURES.contains(&"vlm-onnx-fallback"));
        // v8.15.4 WebSocket vision pre-processing
        assert!(FEATURES.contains(&"websocket-vision-preprocessing"));
        assert!(FEATURES.contains(&"vlm-dual-ocr-describe"));
        assert!(FEATURES.contains(&"vision-prompt-augmentation"));
        // v8.16.0 image generation
        assert!(FEATURES.contains(&"image-generation"));
        assert!(FEATURES.contains(&"diffusion-sidecar"));
        assert!(FEATURES.contains(&"prompt-safety-classifier"));
        assert!(FEATURES.contains(&"output-safety-classifier"));
        assert!(FEATURES.contains(&"image-generation-billing"));
        assert!(FEATURES.contains(&"image-content-hashes"));
        // v8.16.1 auto-route image intent
        assert!(FEATURES.contains(&"auto-image-routing"));
        // v8.17.0 thinking mode
        assert!(FEATURES.contains(&"thinking-mode"));
        assert!(FEATURES.contains(&"per-request-thinking"));
        assert!(FEATURES.contains(&"default-thinking-mode-env"));
        // v8.17.1 thinking injection bugfix
        assert!(FEATURES.contains(&"thinking-post-processing"));
        // v8.17.2 thinking off conciseness
        assert!(FEATURES.contains(&"thinking-off-conciseness"));
        // v8.17.3 GLM-4 default thinking
        assert!(FEATURES.contains(&"glm4-default-thinking"));
        assert!(SUPPORTED_CHAINS.contains(&84532));
    }

    #[test]
    fn test_version_string() {
        let version = get_version_string();
        assert!(version.contains("8.83.0"));
        assert!(version.contains("2026-12-23"));
    }

    #[test]
    fn test_version_format() {
        assert_eq!(VERSION, "v8.83.0-payer-proof-2026-12-23");
        assert_eq!(VERSION_NUMBER, "8.83.0");
        assert_eq!(BUILD_DATE, "2026-12-23");
    }

    #[test]
    fn test_moderation_lists_features() {
        assert!(FEATURES.contains(&"moderation-operator-lists"));
        assert!(FEATURES.contains(&"moderation-verdict-on-complete"));
        assert!(FEATURES.contains(&"moderation-hold-codes"));
        assert!(FEATURES.contains(&"hash-list-match-sentinel"));
        assert!(FEATURES.contains(&"moderation-degraded-health"));
        assert!(FEATURES.contains(&"moderation-batched-frames"));
    }

    #[test]
    fn test_ltx_tracker_log_features() {
        assert!(FEATURES.contains(&"ltx-tracker-log-honesty"));
    }

    #[test]
    fn test_ltx_ws_write_bound_features() {
        assert!(FEATURES.contains(&"ltx-ws-write-bound"));
        assert!(FEATURES.contains(&"oq-l24-wedged-client"));
    }

    #[test]
    fn test_ltx_panic_safety_features() {
        assert!(FEATURES.contains(&"ltx-panic-safety"));
        assert!(FEATURES.contains(&"ltx-panic-forfeits-pending-proof"));
    }

    #[test]
    fn test_fc16_session_auth_features() {
        assert!(FEATURES.contains(&"fc1-session-auth"));
        assert!(FEATURES.contains(&"vault-delegated-sessions"));
        assert!(FEATURES.contains(&"v1-health-alias"));
    }

    #[test]
    fn test_model_validation_features() {
        assert!(FEATURES.contains(&"model-validation"));
        assert!(FEATURES.contains(&"dynamic-model-discovery"));
        assert!(FEATURES.contains(&"sha256-model-verification"));
        assert!(FEATURES.contains(&"host-authorization-cache"));
        assert!(FEATURES.contains(&"startup-model-validation"));
        assert!(FEATURES.contains(&"contract-model-queries"));
    }

    #[test]
    fn test_crypto_params_fix_features() {
        assert!(FEATURES.contains(&"sdk-compatible-ecdh"));
        assert!(FEATURES.contains(&"sha256-shared-secret"));
    }

    #[test]
    fn test_http_checkpoint_features() {
        assert!(FEATURES.contains(&"http-checkpoint-endpoint"));
        assert!(FEATURES.contains(&"checkpoint-index-api"));
    }

    #[test]
    fn test_encrypted_checkpoint_features() {
        assert!(FEATURES.contains(&"encrypted-checkpoint-deltas"));
        assert!(FEATURES.contains(&"checkpoint-encryption"));
        assert!(FEATURES.contains(&"recovery-public-key"));
    }

    #[test]
    fn test_harmony_parsing_features() {
        assert!(FEATURES.contains(&"harmony-message-parsing"));
        assert!(FEATURES.contains(&"clean-checkpoint-messages"));
    }

    #[test]
    fn test_s5_portal_migration_features() {
        assert!(FEATURES.contains(&"platformless-ai-s5-portal"));
        assert!(FEATURES.contains(&"sia-decentralized-storage"));
    }

    #[test]
    fn test_chat_ws_write_bound_feature() {
        // v8.62.3: bounded chat streaming writes.
        assert!(FEATURES.contains(&"chat-ws-write-bound"));
    }

    #[test]
    fn test_transcode_final_claim_features() {
        // v8.62.2: batched final claim and the sidecar failed-status read.
        assert!(FEATURES.contains(&"transcode-final-claim-batched"));
        assert!(FEATURES.contains(&"transcode-sidecar-failed-status"));
    }

    #[test]
    fn test_transcode_outputs_wait_features() {
        // v8.62.1: the outputs wait and the source CID network check.
        assert!(FEATURES.contains(&"transcode-outputs-wait"));
        assert!(FEATURES.contains(&"transcode-source-cid-network-check"));
    }

    #[test]
    fn test_np1_no_plaintext_markers() {
        // v8.66.0 NP1: both markers are on /v1/version, and the old encrypted-deltas marker stays.
        let info = get_version_info();
        let features = info["features"].as_array().unwrap();
        for marker in [
            "checkpoint-deltas-encrypted-only",
            "web-search-opt-in",
            "encrypted-checkpoint-deltas",
        ] {
            assert!(
                features.iter().any(|f| f == marker),
                "/v1/version must list {marker}"
            );
        }
    }

    #[test]
    fn test_session_job_completion_marker() {
        // SCI-C D21: one marker for D15-D20, the string the SDK keys on.
        assert!(FEATURES.contains(&"session-job-completion"));
        assert_eq!(
            FEATURES
                .iter()
                .filter(|f| **f == "session-job-completion")
                .count(),
            1
        );
    }
}
