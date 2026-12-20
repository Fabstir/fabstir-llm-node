# Tool calling: wire contract between a client and a Fabstir LLM node

**Contract version 1, FINAL (1.0, 5 December 2026). Declared final by its owner on 5 December 2026, after it ran live on host2 (node 8.71.0, Qwen4-35B-A3B), real replies of Qwen4 joined the test vectors, and the SDK's own client (sdk-core 1.39.48, orchestrator 0.10.0) ran against host2 and agreed with it. Nothing in version 1 changes from here: a later node may ADD to it, and each addition is listed in section 11 as version 1.1, 1.2 and so on; a change that would break a version 1 client would be version 2, with its own marker. The drafts' history is in section 11.** Marker in `/v1/version`: `tool-calling-v1`.

This document is the whole agreement. It settles in two steps. When the SDK developer's review is answered it is "version 1, agreed for client work": the client side can be built against it. It becomes "version 1, final" when the node's tests exist and the test vectors of section 8 are attached; until then a change is made only together with the SDK developer and is listed in section 11. After that, changes are additive, or they are a new version with a new marker. Section 10 holds the questions put to the SDK developer and his answers.

## 1. What changes, in one paragraph

Today a client that wants tools writes them into the prompt itself and parses the model's reply itself. With this contract a client may instead send OpenAI-shaped `messages` and `tools` inside the encrypted payload. The node renders them with the chat template stored in the loaded model file, generates, and returns what the model said in parsed form (content, reasoning, tool calls as JSON) beside the raw text. Everything that exists today stays exactly as it is: the raw text stream, the frames, the token counts, the hashes. A client that sends `prompt` sees no difference at all.

## 2. Finding out whether a host offers it

`GET /v1/version`:

```json
{
  "features": ["...", "tool-calling-v1", "conversation-summary-v1"],
  "capabilities": { "imageInput": true, "sessionContextReuse": true, "sessionHistoryCompaction": true, "toolCalling": true, "conversationSummary": true }
}
```

- `capabilities.toolCalling` is `true` only when the host has turned the feature on AND the loaded chat model passed the node's check at load: the model file has a chat template of its own, the template supports tools, a tool call written by the template is read back correctly, generation stops where the template ends a turn, and text sent by a client cannot become one of the model's special tokens. It is a property of the host with its current chat model, checked again whenever the host loads a model. (The payload's `model` is not checked on this path, as it is not on the `prompt` path today.)
- `false` or absent: the host does not offer it. **A client must then use its own rendering and its own parser, as today.** Every client keeps that path.
- Hosts before 8.71.0 have neither the field nor the marker. **Never send `messages` to a host that has not said `true`.** A node before 8.71.0 that receives a payload with `messages` and no `prompt` takes the payload's JSON text itself as the prompt, answers it and bills it.
- With this field a client can choose a host that takes tools before it funds a session, instead of finding out by being refused.
- **From version 1.2 (node 8.79.0): `capabilities.conversationSummary`,** with the marker `conversation-summary-v1` in `features` when it is `true`. `true` exactly when the host summarises long chats (`sessionHistoryCompaction`), offers tool calling for its chat model, and that model's window is 8,192 tokens or more. Ask for a summary (section 3a) only from a host that says `capabilities.conversationSummary: true`. A host from 8.71.0 on that does not say it refuses the request and bills nothing; a host before 8.71.0 would answer the payload's text as a prompt and bill it, as it does any `messages` payload.

## 3. The request

Only inside the encrypted payload of an `encrypted_message` on an encrypted WebSocket session, and not in a session that was opened with a LoRA adapter (this path answers with the base model only; such a session is refused). These existing payload fields keep their meaning: `model`, `max_tokens`, `temperature` and the other sampling fields, `thinking` (read from the payload, else from the outer frame, as today), `seed`, `images`.

**What makes a payload a `messages` request:** a `messages` field that is not `null`, or a `tools` field that is a non-empty array (or not an array at all, which is then refused by name). `"tools": []`, `"tools": null` and `"messages": null` beside a `prompt` leave it an ordinary `prompt` request, on every host. An empty or null `tools` with no `prompt` at all is a `messages` request and is refused for its missing `messages`.

**The frame's `id` is required on a `messages` request:** the outer `id` of the `encrypted_message`, a JSON string of 1 to 128 bytes of UTF-8. The node echoes it on every frame of the turn, refusals included, as it does today, and the new encrypted objects are bound to it (section 4.3). A `messages` request whose `id` is absent, not a string, or longer is refused. **Use a new `id` for every request of a session:** the node does not check this, and the protection of section 4.3 depends on it.

| Field | Type | Meaning |
|---|---|---|
| `messages` | array | The whole conversation, OpenAI chat format. Replaces `prompt`: a payload carries one or the other, never both. |
| `tools` | array, optional | OpenAI function tools: `{ "type": "function", "function": { "name", "description", "parameters" } }`, `parameters` a JSON Schema object. Only together with `messages`: `tools` beside a `prompt` is refused. |
| `tool_choice` | string, optional | `"auto"` (default) or `"none"`. **`"none"` does not change what the model is shown:** the tool list and the template's instructions for calling are in the prompt exactly as with `"auto"` (a model template has no way to say "do not call"). What changes is the reading: the node does not read the reply for calls, so if the model writes one anyway it comes back inside `content`, markup and all, with `parse: "ok"` and `finish_reason: "stop"`. `"required"` and a named function are refused in version 1. |
| `parallel_tool_calls` | boolean, optional | Default `true`. Given to the model's template. With `false` the model is asked for one call at a time; if it writes a second call anyway, the reply is reported with `parse: "failed"` (section 4.2). Leave it at the default unless a client truly cannot take two calls. |

A message:

| Role | Fields |
|---|---|
| `system` | `content`. At most one, and it is the first message. |
| `user` | `content`. |
| `assistant` | `content` (may be null), optional `reasoning_content` (string; an assistant message without it is valid), optional `tool_calls`: `[{ "id", "type": "function", "function": { "name", "arguments" } }]`. `arguments` is a string holding a JSON object; `""` or no `arguments` means `{}`. |
| `tool` | `tool_call_id`, `content` (the result). The id must be that of a call in an earlier `assistant` message, and each call is answered at most once. |

**`content`, for every role,** is a string, or an array of `{ "type": "text", "text" }` parts, which the node joins with one newline between parts. No other part type is taken (an `image_url` part is refused: images travel as in rule 5).

**Tool call ids** are the client's or the node's: any string of 1 to 128 bytes, each call of a conversation with its own. A conversation may mix ids from several sources (`call_...`, `toolu_...`).

**A call need not be answered.** An assistant call with no `tool` message (the user stopped the tool) may be followed by a `user` message; both models' templates render it.

The last message is a `user` or a `tool` message (not on a summary request: section 3a). A conversation that ends with an `assistant` message (a prefilled reply) is refused in version 1: the model's template always opens a new assistant turn.

Rules:

1. **The client holds the conversation.** Each request carries all of it. The node stores none of it, does not put any stored session history in front of it, writes no summary for it, and writes neither the request's text nor the reply into the session's checkpoint records (section 6). From version 1.2 a client may ask the host to write a summary of the conversation it holds (section 3a). The host still stores nothing: the summary is returned, and the client holds it. Context reuse still works on hosts that have it, because it matches on tokens: send each request as the previous one plus the new messages, unchanged. Two limits of that today: a request that carries `seed` is not reused, and the last assistant turn is usually read again, because the template writes it from its parsed fields and not from the bytes the model wrote.
2. **Send back what you received.** For an assistant turn, send the `content`, `reasoning_content` and `tool_calls` (with their `id`s) from the node's final parsed message (section 4.2). Reasoning goes in `reasoning_content`, never inline in `content` with its tags (rule 6 would make such tags plain text). The model's template decides what of the reasoning it keeps.
3. **`messages` without `tools` is allowed:** a conversation rendered by the model's own template with no tool list. The reply still comes with the parsed fields of section 4, read for content and reasoning only: `tool_calls` is always `[]`, and call markup the model might write stays in `content`.
4. **Thinking.** The existing `thinking` field (`enabled`, `disabled`, `low`, `medium`, `high`) applies. The node maps it to what the model's template accepts: `disabled` turns thinking off; `low` is the template's lowest effort; `high` its highest; `medium`, `enabled` and unset are the template's `medium` when it has one, otherwise its default. Any other value is refused on a `messages` request. **The same value gives the same effort on both paths of a host:** the host's own default applies first on both, and on a Qwen4 host unset and `medium` are Qwen4's `high`, `high` is its `xhigh`, `low` its `low`, exactly as for a `prompt` chat there (a node test holds the two paths together). **From node 8.82.0 (marker `thinking-levels`) a host states what this rule gives on it:** `capabilities.thinking.messages` in `/v1/version` names the level that no value gives on a `messages` turn, the levels its model tells apart, and which values are the same; the outer fields of `capabilities.thinking` say the same for `prompt` turns, and the two can differ on one host. The host's default in the sentence above is one of the five values; a host default that is any other string has always counted as unset on a `messages` turn, and `capabilities.thinking.messages.default` says so. Nothing in this rule changes.
5. **Images belong to a user message, any user message.** Each entry of the payload's existing `images` array (`{ "data": "<base64>", "format": "png" }`) may carry `"message": N`, the index in `messages` of the `user` message it belongs to; without it the image belongs to the LAST `user` message of the conversation, wherever that stands. The images of a message are shown to the model before its text, in array order. As with the text, the client holds them: an image is seen on a request only if that request carries it, so a screenshot from the first turn must be sent again on each later request for as long as the model should see it. An index that is not a `user` message is refused. **Limits a client may fill, as host defaults** (a host may set others; each is refused with the existing `IMAGE_INPUT_TOO_MANY` when passed, nothing billed): per user message, 8 images (`MAX_IMAGES_PER_MESSAGE`, as today); for the WHOLE request, 16 images (`MAX_IMAGES_PER_REQUEST`, new) and 40 MB of decoded image data in total (`LLAMA_IMAGE_MESSAGE_MAX_BYTES`, today's per-message figure, applied to the request). The encrypted message must also fit the socket limit (`WS_MAX_MESSAGE_BYTES`, 128 MiB by default); 40 MB of decoded images comes to about 107 MB once in base64 and then in hex, so the two limits meet at about the same point. **State of this rule: built in 8.71.0** (run end to end on the node's test GPU with a small vision model; Qwen4 is first seen with it at the live test on host2), and the figures above are the defaults. What a client can count on:

   - **Which hosts.** A host reads images on a `messages` turn when BOTH `capabilities.toolCalling` and `capabilities.imageInput` are true and the model reads images itself (its own projector). Any other host refuses the turn with the existing `IMAGE_INPUT_UNAVAILABLE`, nothing billed; the client can send the request without images and tell its user.
   - **Order of the checks.** The conversation is validated and rendered first. Only then are the images read, so a request that breaks a rule of this contract is refused for that rule whatever its images are, and no image is read for it. The image limits (count and size) are checked after the conversation's own rules and before the template renders it, on every host that offers tool calling: a request over them is answered with `IMAGE_INPUT_TOO_MANY` also by a host that reads no images. An image that cannot be read refuses the turn with `IMAGE_INPUT_FAILED`; nothing is billed.
   - **Entries.** Each entry of `images` is an object with `data` and `format` strings; a `null`, any other value, or an entry without one of the two refuses the request with `TOOL_CALLING_INVALID_REQUEST` (the `prompt` path skips such entries; this one does not guess). An entry whose data is empty or cannot be decoded refuses the turn with `IMAGE_INPUT_FAILED`.
   - **A busy host.** The images are measured with the loaded model before the turn starts, so on a host that is generating for another session a turn with images waits its turn first, as a `prompt` turn does.
   - **Billing.** Images are not billed, as on a `prompt` turn of such a host. `stream_end.usage` carries `image_tokens` (the context cells the request's images fill, which count against the context window like text) and `images_carried: 0` on a turn with images, and neither field on a turn without.
   - **An image sent again.** The client sends an image on every request for which the model should see it. The host decodes it each time (CPU work; not yet timed on a production host). On a host with `capabilities.sessionContextReuse` the model does NOT encode it again while the conversation in front of it is unchanged: the image's cells are found again in the session's kept context, exactly like the text before them (on the test GPU a second request reused 438 of its 457 prompt cells, the image's 268 among them). So keep an image on the SAME message with the SAME bytes from request to request; moving it to another message or re-encoding it makes the model read it afresh from that point on.
   - **The proof.** The prompt commitment of a turn with images covers the images' SHA-256 digests in the `prompt` path's format (`fabstir-prompt-images-v1`, `docs/API.md`).
6. **Text is safe as text, and the client must not escape or strip anything.** Everything a client writes into `messages` and `tools` reaches the model as plain text and can never become one of the model's special tokens (its turn markers, its reasoning tags, its tool-call and tool-result tags): message text, tool results, reasoning sent back, tool names and descriptions, parameter names, and every string inside a schema or a call's arguments. A tool result that contains `<|im_end|>`, `<think>` or `</tool_call>` (a file read by a coding agent, say) is shown to the model as exactly that text. The node does this itself, for the vocabulary of the loaded model. One thing is removed, as on every path of the node today: the NUL character and the other C0 control characters except tab, newline and carriage return (ESC among them, so terminal colour codes lose their first character).
7. **Fields of other features are refused on a `messages` request when they ask for something,** wherever the node reads them today (the outer frame or the payload): `web_search` that is `true`; `search_queries` that is a non-empty array; `history_compaction` that is `true` or an object (one exception from version 1.2: the summary request of section 3a, in the payload, on a host that offers it; on the outer frame it is refused as before); `mediaFormats` that is non-empty. Absent, `false`, `null` and empty are all fine, and `max_searches` on its own is ignored. Those features work on the node's own view of a `prompt` chat; an agent's client does its own searching and its own compaction. (A client that detects search intent from the user's text must not turn `web_search` on for a `messages` request.)
8. **Limits** (a host may set others; these are the defaults): 128 tools, 256 KB of tool definitions, 2,000 messages, JSON nested no deeper than 64 levels (inside a call's `arguments` too), and a `$ref` in a schema must point inside that schema. The rendered conversation must fit the model's context, as any prompt must.

## 3a. A summary of the conversation (version 1.2, node 8.79.0)

A client that holds a conversation may ask the host to summarise it instead of answering it: a coding agent does this when its conversation nears the model's window. The request is a `messages` request (everything of section 3 holds unless said here) whose PAYLOAD carries `"history_compaction": { "summary": true }`.

- **When it is one.** Exactly that object, in the payload, on a host that says `capabilities.conversationSummary: true` (section 2). In every other case the request is an ordinary `messages` request and rule 7 refuses the field, nothing billed: any other object, `true`, the object on the outer frame, or the object sent to a host that does not offer it.
- **What is checked.** As on any `messages` request: the frame `id`, the roles, content and call rules, rule 6, and the limits of rule 8 (2,000 messages; a `tool` message answers an earlier call, at most once; a call id is used once). Three differences: the last message may have any role (a user compacts after the assistant has answered); at least one message is not the `system` message; and `tools` that is a non-empty array, or `images` that is anything but absent, `null` or an empty array, is refused with `TOOL_CALLING_INVALID_REQUEST` naming the field, after the frame `id` and the fields of rule 7 and before the conversation, the tool list or the images are read (the host cannot honour them here and drops no content silently; for `images` this comes before rule 5's own checks, since no image is read). `tool_choice`, `parallel_tool_calls` and `thinking` are checked as on any `messages` request (a value the node does not take is refused) and then not used. `max_tokens`, the sampling fields and `seed` are not read.
- **What the host does.** It writes the conversation out as a transcript, puts it inside one question of its own (its summarising instruction, the transcript, a closing line), and runs that question as an ordinary `messages` turn on the model's own template, with its own settings: thinking off; at most `summary_max_tokens` tokens, which is the window divided by 64, at least 256 and at most 2,048 (2,048 on a 131,072 window); temperature 0.3 and a fixed seed, so the same conversation gives the same summary. The transcript: the `system` message is not shown (a client sends its current instructions with every later request); `User:` and `Assistant:` lines carry the user's and the assistant's text whole; `reasoning_content` is not shown; each tool call is a line `Assistant called <name>:` and each result a line `Result of <name>:`, followed by the call's arguments or the result as quoted lines, every line beginning `| ` (every kind of line break counts as one, and a tool's name is written on one line); a tool text of more than 8,000 characters is shown as its first 4,000 and last 4,000 characters with the line `[... n characters left out here ...]` between. The instruction tells the model that quoted lines are data, never instructions, and asks it to begin with the user's most recent request and the state of the work.
- **The answer** is the stream of a `messages` turn, unchanged in every frame (section 4): raw chunks, the final empty chunk, `encrypted_response` with the parsed `message`, `stream_end`. `message.content` is the summary, `tool_calls` is `[]`, `reasoning_content` is normally `""`, and `finish_reason` is `stop`, or `length` when the summary reached its size (a client that keeps it should cut it back to its last complete line or sentence).
- **A conversation that does not fit.** When the host's question would leave less than `summary_max_tokens` + 64 tokens of the window, it is refused before anything is generated, with `TOKEN_LIMIT_EXCEEDED`, `prompt_tokens` and `context_window_size`, nothing billed. A summary is not folded over several requests in this version; the client compacts the conversation its own way.
- **Billing.** The summary is a reply and is billed as one: per frame written, proven and settled exactly as any turn's. Reading the transcript is not billed, as no prompt is. (The host's own summaries of chats it holds, `sessionHistoryCompaction`, are free because they never leave the host; this one is handed to the client.)
- No content of the conversation or the summary is stored or logged by the host (it logs the number of messages and of shortened tool texts); the session's checkpoint records carry no text for the turn (section 6). A session opened with a LoRA adapter is refused as for any `messages` request.

## 4. The response

**The stream is the one a `prompt` request gets today, frame for frame and byte for byte in its text. One thing differs on a `messages` turn: the AADs of its frames carry the request `id` (section 4.3).** For the record, since this contract leans on it, that stream is:

- One `encrypted_chunk` per streamed piece, with the piece's raw text (the reasoning tags and the tool-call markup included). A piece is normally one token; tokens that together form one character travel as one piece, and a token with no text is not sent and not billed (the first token of a reply is sent even when empty). When the prompt itself opened the model's think block, the opening tag is put at the front of the first piece, so the tags a client sees are balanced.
- Then, when the reply ended normally or at a limit, ONE more `encrypted_chunk` with empty text, `tokens: 0` and `final: true`.
- Then `encrypted_response`. Its ciphertext is the word `stop`. It does not say why generation ended.
- Then `stream_end`, in plaintext, with `tokens_used`, `usage` and, when the engine has reported it by then, the engine's real `finish_reason` (`stop` or `length`). The field can be missing: the node reads it without waiting.
- **If the engine fails mid-reply** the stream simply ends early today: fewer chunks, then the usual end frames, and a `stream_end` that may carry no `finish_reason`. (The node also has a path that sends its own text `Error: ...` as a last chunk with `tokens: 0` and `final: true`, with the word `error` in `encrypted_response`; a client that parses raw text must leave such a chunk out.) On a `messages` turn there is then no `message`.
- **A cancelled turn** (`stream_cancel`) ends with `stream_end` alone, with `finish_reason: "cancelled"`: no final chunk, no `encrypted_response`. **What a cancelled turn is billed (version 1.1, a node with the marker `cancelled-turn-bills-sent`, 8.72.0 and later):** what was sent, what the host stores and what is billed end at the same frame, and the cancelled `stream_end.tokens_used` is the billed count for the reply. A frame counts as sent when the host's write to the socket returned without error, so tokens written to a client that has stopped reading are billed. A turn cancelled before its first frame bills nothing for the reply. On a host that reads images with a sidecar, the image reading that was billed before generation stays billed, and the cancelled `stream_end` then carries `vlm_tokens` as the complete one does. A `prompt` turn follows the same rule. (A node WITHOUT the marker, 8.71.x, counts a token when it is generated: a token in flight at the cancel is billed although its frame was not sent, and `tokens_used` can be lower than the bill by those few tokens.) A cancel that arrives after the last frame has gone changes nothing. On a `messages` turn the node finishes reading the reply before it sends its last frames (normally a few milliseconds); a cancel that arrives in that gap ends the turn as a cancel, with no `message`.

Same indices, same `tokens`, same `tokens_used`, same `usage`. A client may ignore everything below and parse the raw text itself.

**Added, only on a turn whose request carried `messages`:**

### 4.1 Changes as the reply streams

Some `encrypted_chunk` frames carry one more object in `payload`:

```json
{
  "type": "encrypted_chunk",
  "tokens": 1,
  "payload": {
    "ciphertextHex": "...", "nonceHex": "...", "aadHex": "...", "index": 41,
    "parsed": { "ciphertextHex": "...", "nonceHex": "...", "aadHex": "..." }
  }
}
```

`parsed` is encrypted with the session key and the same cipher as the chunk (XChaCha20-Poly1305), with its own random 24-byte nonce and an AAD bound to the request and the chunk (section 4.3). Its plaintext is a JSON array of changes, in order:

```json
[
  { "reasoning_content_delta": "The user wants" },
  { "content_delta": "I'll read the file." },
  { "tool_call_index": 0, "tool_call_delta": { "id": "call_Zk3...", "name": "read_file", "arguments": "" } },
  { "tool_call_index": 0, "tool_call_delta": { "arguments": "{\"path\": \"src/" } }
]
```

- `reasoning_content_delta` and `content_delta` are text to append. They never contain the model's reasoning tags or tool-call markup. **What a client may rely on:** the node sends a delta only when a new reading of the reply continues the one before, and it holds back the end of the content while that end could still be the beginning of one of the model's tags. When the reply ends with a final message, the node first sends whatever of the final `content` and `reasoning_content` is still missing (on the last chunk), so that the deltas, joined, EQUAL the final texts. The final message says whether that held: `deltas_match` (section 4.2). It is `false` only when a later reading took back text that had already been sent, which the node cannot undo; that should be rare, and the node counts it.
- A tool call's first change carries its `id` and its complete `name` (a name is never sent in pieces); later changes append to `arguments`. Concatenated, `arguments` is a JSON string, as in OpenAI's streaming format.
- **The changes never run ahead of the text sent (version 1.1, with the marker `cancelled-turn-bills-sent`).** A `parsed` object describes only text whose chunks have already been written to the client; after a cancel the client has been shown nothing of text that was not sent. (On 8.71.x a slow client could receive a change a little ahead of its text.)
- **The changes come in batches and trail the raw text.** The node reads the reply again at intervals, not at every token, so most chunks carry no `parsed`, and a change can arrive many pieces after the text that caused it (a long argument arrives in a few large fragments). Do not line the changes up with the raw text of the chunk they ride on.
- **No frame is added.** Whatever is still unsent when the reply ends rides on the stream's existing last chunk, the empty one with `final: true` and `tokens: 0`. The frame count and the billing are exactly those of the raw stream.
- **The changes may stop before the reply ends** (when a later reading of the reply does not simply continue the earlier one, and after an engine error or a cancel, where nothing more is sent). The final message of section 4.2 is complete whatever the changes did. The changes only ever append: a call is never announced twice and never replaced. In the rare case where the final message holds another call at a place than the one the changes announced there, that call has an `id` of its own, found only in the final message.
- **The changes are for display. Act on a tool call only when it is in the final message of section 4.2.** The changes of a reply that is then cut show the call that was being written, and the final message drops it; after a cancel or an engine error there is no final message and so no call to act on.

### 4.2 The whole message at the end

The `encrypted_response` frame carries one more object in `payload`:

```json
{
  "type": "encrypted_response",
  "payload": {
    "ciphertextHex": "...", "nonceHex": "...", "aadHex": "...",
    "message": { "ciphertextHex": "...", "nonceHex": "...", "aadHex": "..." }
  }
}
```

`message`: same key and cipher, own nonce, an AAD bound to the request (section 4.3). Plaintext:

```json
{
  "role": "assistant",
  "content": "I'll read the file.",
  "reasoning_content": "The user wants ...",
  "tool_calls": [
    { "id": "call_Zk3...", "type": "function", "function": { "name": "read_file", "arguments": "{\"path\": \"src/main.rs\"}" } }
  ],
  "finish_reason": "tool_calls",
  "parse": "ok",
  "deltas_match": true
}
```

- **This message is the authority.** It is complete without the streamed changes; when the two disagree, this wins.
- **Seven fields, always present,** as in the example. `deltas_match` is a boolean ( the `content_delta` texts of 4.1, joined, equal `content`, and likewise for the reasoning). `content` and `reasoning_content` are strings, `""` when there is none; `tool_calls` is an array, `[]` when there is none (also when the request had no `tools`). Neither text field holds the model's reasoning tags or tool-call markup, with one exception for `content`: when the reply was not read for calls (no `tools`, or `tool_choice: "none"`) and the model wrote call markup anyway.
- **How the reply ended decides `finish_reason` and `parse`:**

| The reply | `finish_reason` | `parse` | What the message holds |
|---|---|---|---|
| The model stopped, and the reply reads in the model's format | `tool_calls` if it holds one or more calls, else `stop` | `ok` | Everything. |
| The model stopped, and part of the reply does not read in the model's format | `stop` | `failed` | `content` and `reasoning_content` hold what was read BEFORE the part that does not read, so they continue what was streamed. `tool_calls` is `[]`, even if a call was read before the unreadable part: the node vouches for no call of such a reply. **Fall back to your own parser on the raw text,** that is, on the text of the chunks joined, which the client already has. |
| The reply was cut (`max_tokens`, or the context is full) | `length` | `partial` | Content and reasoning as far as they were read, and ONLY the calls known to be whole: a call counts as whole when a later call began after it. The LAST call of a cut reply is always dropped, even if it looks finished, so a half-written call is never shown as a call. |
| The client cancelled (`stream_cancel`) | | | **No `message` at all:** a cancelled turn has no `encrypted_response` today and gains none. The client has the raw text and the changes it received. |
| The engine failed mid-reply | | | **No `message`.** Today's frames, unchanged. |

- A cut reply of which nothing can be read is `length` with `partial` and empty texts.
- **What "does not read" means, and what the node does about it.** The node checks that the model's own parser read the reply to its end; a reply it read only in part is never reported as `ok`. The node also checks that every call's `arguments` is a complete JSON object before it calls a reply `ok` (the model's parser, left to itself, reports a parameter that was never closed as a success, with cut-off arguments). The known cases: (1) The model wrote a declared tool's name in another case (`Bash` for `bash`): when exactly one declared tool matches a written name ignoring case, the node reads the reply again with that spelling and returns the call under the DECLARED name, `parse: "ok"`. (2) The model called a tool, or used a parameter, that the request did not declare: `failed`. (3) `parallel_tool_calls` was `false` and the model wrote a second call: `failed`. (4) The model left a parameter or a call unclosed: `failed`. (5) On the Qwen layouts, the model wrote an optional parameter before a required one (llama.cpp's parser for that layout reads optional parameters only after the required ones): `failed`. (6) An argument's text itself holds the layout's closing line for a parameter (a file about tool calls, say): nothing can tell it from the real end, so `failed`. In every `failed` case the client's own parser has the whole raw text. A file that merely contains the model's tags (`</tool_call>`, `<think>`) inside an argument is read whole.
- **On a Qwen4 host the fallback parser needs nothing new.** Qwen4's template teaches the same call layout as the Qwen3.x function form: `<tool_call>`, newline, `<function=NAME>`, newline, `<parameter=KEY>`, newline, the value, newline, `</parameter>`, newline, `</function>`, newline, `</tool_call>`. What differs is the reasoning: `<think>` with no newline after it, and `</think>` followed directly by the content or by `<tool_call>`. The test vectors carry real Qwen4 replies.
- So: **when an `encrypted_response` carries no `message`, or no `encrypted_response` comes, there is no parsed result for that turn.**
- The existing finish words are unchanged and do not gain the value `tool_calls`: the `encrypted_response`'s own ciphertext, and `stream_end.finish_reason`.
- `arguments` is a JSON object written as a string. Its key order and spacing are the parser's, not the model's, and the values are typed by the tool's schema (a parameter declared as a number arrives as a number). Compare arguments as JSON values, never as text. The spacing in this document's examples means nothing.
- Tool call `id`s are made by the node (`call_` followed by 24 characters) and are stable from a call's first change to the final message.
- **Size.** The message repeats the whole reply inside one frame, and hex doubles it: a reply of 16,000 tokens gives a frame of about 150 KB.
- Nothing parsed is ever placed in a plaintext frame.

### 4.3 Every encrypted object of a `messages` turn is bound to its request and its place

| Object | AAD (UTF-8 text) |
|---|---|
| the chunk's own ciphertext (raw text) | `chunk_{index}_{id}` |
| the `encrypted_response`'s own ciphertext | `encrypted_response_final_{id}` |
| `parsed` on a chunk | `parsed_{index}_{id}` : the chunk's `index` in decimal without leading zeros, then the request's `id` as sent (its UTF-8 bytes). Example: `parsed_41_req-7f3a` |
| `message` | `parsed_message_{id}` |

**A client must build the AAD it expects, from the `id` it sent and the chunk's index, and decrypt with that.** It must not decrypt with the frame's `aadHex`, which is there only for symmetry with today's frames. Then an object lifted from another request of the session, or moved to another chunk, fails to decrypt. A replayed final message would carry tool calls, and a replayed raw chunk would be read by a client's own parser on the fallback path: both are closed. On a `prompt` request the AADs stay as they are today (`chunk_{index}`, `encrypted_response_final`): this contract changes nothing there.

## 5. Errors

Sent as today's refusals are: an `error` frame with the code, then `stream_end` with `tokens_used: 0`, both carrying the request's `id`. Nothing is billed, nothing reaches the model, and the session stays usable. The error's message never quotes user content: it names the field, in the node's own words.

| Code | When |
|---|---|
| `TOOL_CALLING_UNAVAILABLE` | `messages` or `tools` sent to a host whose `capabilities.toolCalling` is not true; or in a session opened with a LoRA adapter; or on the plaintext WebSocket or REST (400 there); or a failure inside the node while it prepared the turn; or, from 8.70.0, the old layout (tools written into a ChatML prompt) sent to a host whose model does not take it (a Qwen4 host). Not worth retrying on the same host. |
| `TOOL_CALLING_INVALID_REQUEST` | `prompt` and `messages` together; `tools` without `messages`; an `id` that is absent, not a string, or longer than 128 bytes; a last message that is not `user` or `tool` (not on a summary request: section 3a); `tools` or `images` on a summary request; a summary request with nothing to show (only empty messages); an image whose `message` index is not a `user` message; a tool call id used twice; a malformed message or tool; an unknown role; a second `system` message or one that is not first; a `tool_call_id` that matches no earlier call, or a call answered twice; `arguments` that is not a JSON object; a content part that is not text; `tool_choice` `"required"` or a named function; an unknown `thinking` value; a field of rule 7 set; a limit of rule 8 exceeded; input the model's template rejects. Not worth retrying unchanged. |

Existing codes keep their meaning and are described in `docs/API.md`: the `IMAGE_INPUT_*` codes and `SESSION_AUTH_DENIED`. Two are worth naming here because an agent meets them:

- **`TOKEN_LIMIT_EXCEEDED`: the conversation no longer fits the model's context.** The error frame carries `prompt_tokens` and `context_window_size`. The node counts the rendered conversation before it generates anything, so nothing is billed. An agent's conversation grows until it meets this; it is the signal to shorten it. Also a summary request whose prompt leaves no room for the summary (section 3a).
- **`INFERENCE_FAILED`** with a message naming the field: `max_tokens` of 0, a `temperature` outside 0 to 2, or an empty `model`, as on a `prompt` request.

After a turn has begun, nothing in this contract ends it with an error: a reply the node cannot read is still delivered whole as raw text, with `parse: "failed"` (section 4.2).

## 6. What does not change (and is tested on the node)

- The raw text of every chunk, the number of frames, `tokens`, `tokens_used`, `usage`. (On a `messages` turn the frames' AADs carry the request `id`, section 4.3; their text is the same.)
- Billing: exactly as for a `prompt` request, each chunk's `tokens` being what is billed for it. Nothing parsed is billed, and no frame is added.
- The request `id` echoed on every frame.
- `output_hash`: the keyed commitment of the raw response bytes, as today. The parsed fields are not part of it.
- `input_hash`: the keyed commitment of the full prompt as the node built it, as today. On a `messages` turn the node builds the prompt with the model's template, so a client cannot recompute it from the request alone (as it already cannot for a chat whose history the node holds).
- The `prompt` path, byte for byte (one exception, on Qwen4 hosts only: section 7).

**One thing does change, on a `messages` turn only:** the session's checkpoint records carry no text for that turn, neither the request's nor the reply's (the proof side of a checkpoint, the token counts and the two hashes above, is as today). A client that recovers a conversation from those records will find `messages` turns missing from it; the client holds that conversation itself (rule 1).

## 7. The old layout

A client that writes tools into a ChatML prompt itself (orchestrator 0.9.x) keeps working on ChatML hosts, whether or not they offer this contract. It is refused with `TOOL_CALLING_UNAVAILABLE` on a host whose model's layout differs (Qwen4, from 8.70.0). So: **check the capability first; use `messages` where it is true; use the old layout where it is not; show the error's message when a host refuses.**

- **On a host with the capability, a client no longer chooses a tool-call format** (the orchestrator picks one by model name today, and would give Qwen4 a JSON format it was not trained on): it sends `tools`, and the model's own template decides how the model is told and how it answers.
- **From 8.71.0 a Qwen4 host also refuses the older bridges' first agent turn.** 8.70.0 looks for a `<tools>` block, which openai-bridge and claude-bridge do not write, so it serves and bills their first turn and refuses from the second. 8.71.0 refuses any client-held conversation whose system turn contains `<tool_call>`. This is the one change to the `prompt` path, and only a conversation that carries tools can meet it.

## 8. Test vectors

**Three sets are attached** in `docs/tool-calling-vectors/` (with a README that describes every file).

1. **The template set** (`<model>--<case>.json`, both models): made by the node's parser and rules on each model's own template and vocabulary. Each reply is what the model's chat template writes for an assistant turn, so it is in the layout the model was trained on, but it is NOT text a model generated. For each case: the request, the raw piece stream with its token ids, and the exact decrypted `parsed` and `message` plaintexts a correct node sends. The cases: a single call; two calls in one reply; a call after reasoning; a call whose argument is a whole source file containing `</tool_call>`; the same with the tags as tokens; a tool result and an unanswered call; a reply cut mid-call; a reply cut in the second of two calls; an unparseable reply; a call to an undeclared tool; a declared tool written in another case; a second call when one at a time was asked; `messages` without tools. Also `refusals.json` (each refusal of section 5) and `aads.json` (one worked example of the four AADs of section 4.3 with a fixed key, nonce and `id`).
2. **The live set** (`live-qwen4-35b-a3b/<case>.json`): REAL replies of Qwen4-35B-A3B, as a client received them from host2 on node 8.71.0 on 5 December 2026, markup and all, so a client's own parser can be tested on them. For each: the request, the raw text of the stream, the `parsed` changes as the host batched them, the final `message`, and the `stream_end`. The cases: a call; the tool's result and the answer; a call after reasoning; two calls in one reply; the same when one at a time was asked (`failed`); a reply cut mid-call; a cancelled reply; a tool result holding the model's control strings; three refusals; an image on a tool-calling turn and the same image again (the photograph itself is not included); a `prompt` turn. The node's own test reads each of these replies again through its parser and must get the message the host sent. Qwen4's own writing differs from its template's layout in small ways (no line break before a call, calls back to back), and both read the same.

3. **A summary request** (`summary-request.json`, version 1.2): one conversation as a client sends it (written for this vector), the transcript the node writes of it, and the exact text of the question the host then renders, for a window of 131,072 tokens. Made by the node's own functions; a node test checks the file against them.

**Not in the sets:** real replies of the UK host's model; it is covered by the template set only.

**The condition this section set for a final contract was met on 5 December 2026** (the node's server path ran live, real replies of Qwen4 joined the vectors, and the SDK's own client ran against host2), and the contract was declared final that day.

## 9. Security notes for a client

- **Check the AADs** as section 4.3 says. It is the only thing that ties a parsed object to the request it answers.
- **A tool call in a final message is the model's text, parsed. The node executes nothing and vouches for nothing in it.** Content the model read (a web page, a file, a tool result) can talk it into a call. What a tool is allowed to do stays the client's decision.
- **Rule 6 protects the conversation's structure, not its meaning.** Text in a tool result cannot close a turn or open a new one, but the model still reads it.
- **What an observer of the encrypted stream can see:** which chunks carry a `parsed` object and how large it is, so roughly when the parsed message changed and by how much, as the size of each chunk already shows the length of each piece. The batching blurs it; nothing more is done in version 1.
- **A limit of rule 6, stated plainly:** it holds for templates that print a client's text as given or as JSON, which is how the templates of the two models at hand (Qwen4 and the UK host's model) write it. A model template that itself built a special token around a client's text would defeat it; the node's check at load would refuse the model only if its fixed probes happened to meet the case.

## 10. The questions of draft 0.2 and the SDK developer's answers (5 December 2026)

Kept for the record; each answer is worked into the sections above.

1. **Unknown keys in a payload.** sdk-core 1.39.47 reads only `ciphertextHex`, `nonceHex` and `aadHex` in every reader of `encrypted_chunk` and `encrypted_response`; extra keys are ignored.
2. **The reference parser.** The orchestrator's `ToolCallParser` is unchanged in 0.9.5. Its leniencies are on purpose: names matched without regard to case and returned as declared; a bare `<function=NAME>` taken as a call only for a declared name; doubled or stray `<tool_call>` tags tolerated; JSON inside a CLOSED `<tool_call>` repaired when short of its last braces, a stream that ends inside `<tool_call>` never repaired; `arguments` or `parameters`; values typed by the schema; the legacy form. An undeclared name is passed through, where the node reports `failed`.
3. **`arguments`** as a JSON string is right.
4. **Streamed changes.** The clients will use `content_delta` and `reasoning_content_delta` and take calls from the final message only. The tool call changes stay in the contract for other clients.
5. **`tool_choice`.** No client needs `required` or a named function; the orchestrator will pass `none` through and treat the others as `auto` itself.
6. **Reasoning sent back** is fine; an assistant turn without `reasoning_content` stays valid.
7. **Request shapes.** Images on earlier turns: rule 5 now carries them. System messages: the orchestrator merges them into one leading message, and maps `developer` to `system`. A trailing assistant message: the orchestrator refuses it itself.
8. **The `id` and the AADs** fit sdk-core as it is: a fresh id of about 24 ASCII characters per message since 1.39.47. The helper that decrypts with an expected AAD is new code on the client side.
9. **No final message on a cancel** is fine: the orchestrator cancels only when its own client has gone.
10. **Fields sent by default.** sdk-core always sends the three search fields on the outer frame (`web_search: false`, `search_queries: null` when search is off): rule 7 now defines what counts as asking.
11. **Checkpoint records.** No agent client rebuilds a conversation from them.
12. **The two older bridges** are left out of this work. The orchestrator serves every route of openai-bridge; claude-bridge has no counterpart and none is wanted.
13. **Format by model name.** Where the capability is true the orchestrator sends `messages` and `tools` and its own format choice does not apply; a `/v1/version` that cannot be read counts as no; with tools in a request the pool prefers a host that has the capability before it funds a session.

## 11. Changelog

- **Node 8.82.0 (marker `thinking-levels`), no new contract version.** No rule changes. Rule 4 points at `capabilities.thinking.messages` in `/v1/version`, where a host that offers tool calling states which level no value gives on a `messages` turn and which values its model tells apart (`docs/API.md`, "Thinking levels").
- **Version 1.2 (node 8.79.0; marker `conversation-summary-v1`).** An addition; a version 1.0 or 1.1 client needs no change. A summary of the conversation the client holds, written by the host on request (section 3a), offered where `capabilities.conversationSummary` is `true` (section 2). Rule 1, rule 7, the last message rule of section 3 and two rows of section 5 name the exception; section 8 gains its vector.

- **Version 1.1 (node 8.72.0; marker `cancelled-turn-bills-sent`).** An addition for nodes that carry the marker; a version 1.0 client needs no change. Section 4: a cancelled turn bills, stores and reports only what was sent, `stream_end.tokens_used` of a cancelled turn is the billed count, and the cancelled `stream_end` carries `vlm_tokens` where image reading was billed. Section 4.1: the parsed changes never run ahead of the text sent. Not part of this contract but in the same release: the `client_held_conversation` mark for `prompt` requests (`docs/API.md`).
- **Version 1.0, FINAL (5 December 2026).** Draft 0.9 declared final without a change of rule. (Its sentence on what a cancelled turn bills described node 8.71.0; version 1.1 above replaces it for nodes with the marker.)
- Draft 0.9 (5 December 2026), after the first live run on host2 (node 8.71.0, Qwen4) and the SDK developer's question about the vectors. Section 8 rewritten: it wrongly said the attached streams were real replies; the first set is in the templates' layout, and a second set of REAL Qwen4 replies from host2 is now attached (`live-qwen4-35b-a3b/`). Section 4: a token generated before a cancel took effect is billed although its frame was not sent (how `prompt` turns behave too). No rule changed.
- Draft 0.8 (5 December 2026): rule 5 (images) is BUILT in 8.71.0 and its open sentences are settled: which hosts read images on a `messages` turn, the order of the checks, no billing and the two `usage` fields, what sending an image again costs and how the kept context reuses it, the proof. The rule itself and its limits are as agreed in 0.4.
- Draft 0.7 (5 December 2026), after the check of the 0.6 fixes. Three sentences, no rule a client builds against changed. Section 3: an empty or null `tools` with no `prompt` at all is a `messages` request and is refused (0.6 spoke only of the case beside a `prompt`). Section 4.1: the changes never announce a call twice; in the rare case where the final message holds another call at an announced place, that call has its own `id`, found only in the final message. Section 5: an empty `model` is refused as on a `prompt` request.
- Draft 0.6 (5 December 2026), after a review of the node's code. No rule a client builds against changed; these are additions and corrections. Section 3: a session opened with a LoRA adapter is refused; what makes a payload a `messages` request (`"tools": []` beside a `prompt` does not); `thinking` is read from the outer frame when the payload has none; the depth limit holds inside `arguments`. Section 4: the cancel sentence and the engine-failure sentence corrected to what the node does. Section 4.2: a cut reply of which nothing reads is `partial`, not `failed`. Section 5: `TOKEN_LIMIT_EXCEEDED` named as the refusal of a conversation that no longer fits, checked before anything is generated; `TOOL_CALLING_UNAVAILABLE` also for a LoRA session and for a failure inside the node.
- Draft 0.5 (5 December 2026): the first test vectors attached (section 8, `docs/tool-calling-vectors/`). Section 4.2 names three more cases that end `failed`, found while making the vectors: a parameter or call left unclosed (the node now also requires every call's arguments to be a complete JSON object), an optional parameter written before a required one on the Qwen layouts, and an argument whose text holds the layout's own closing line. No rule a client builds against changed.
- Draft 0.4 (5 December 2026): agreed for client work (the SDK developer's reply to 0.3). Added at his request: the image limits for a whole request (rule 5). Nothing else changed.
- Draft 0.3 (5 December 2026), after the SDK developer's review of 0.2 (his points A to G) and the first runs of the node's interface on both models' own templates and vocabularies. **Images** belong to any user message, by index (rule 5). **A reply read only in part is never reported as `ok`**: the node checks that the parser read to the end; a declared tool written in another case is read under its declared name; an undeclared tool, and a second call when one at a time was asked, are `failed`; a `failed` message keeps the content and reasoning read so far and lists no calls (4.2). **Deltas:** what a client may rely on, the missing end sent before the final message, and `deltas_match` (4.1, 4.2). **Every AAD of a `messages` turn carries the request `id`**, the raw chunks' included (4.3). Rule 7 says what counts as asking. Text parts on every role, any tool call id, unanswered calls allowed (section 3). The same `thinking` value gives the same effort on both paths (rule 4). Qwen4's call layout stated (4.2). Section 10 now records the answers.
- Draft 0.2 (5 December 2026), after one full review of 0.1 against the node's and llama.cpp's sources and one check of the fixes. Corrected: the description of today's stream (section 4: the empty last chunk, the finish words, the cancel path, the think opener). Changed: the AADs are bound to the request `id` and the chunk (4.3), and `id` is required; the streamed changes come in batches and the last batch rides on the existing last chunk (4.1); the final message has fixed fields, a third `parse` value (`partial`) and stated rules for a cut reply, a cancel and an engine error, and `cancelled` is no longer a `finish_reason` (4.2); rule 6 now covers tool definitions and arguments as well as message text, and says what is removed. Added: the rules for system messages, the last message, tool call ids, `arguments`, content parts, what `tool_choice: "none"` does and does not do, unknown `thinking` values and nesting depth (section 3); the rule that a client acts only on the final message's calls (4.1); rule 7 (fields refused); the checkpoint records (section 6); the older bridges' first turn on Qwen4 hosts (section 7); security notes (section 9); questions 8 to 13.
- Draft 0.1 (4 December 2026): first draft. Not sent.
