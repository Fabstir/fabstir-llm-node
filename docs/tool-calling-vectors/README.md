# Test vectors for the tool calling wire contract (version 1)

First set, 5 December 2026. Made by the node's own code (`tests/tc1/vectors.rs`) on the vocabularies and chat templates of the two target models: `qwen4-35b-a3b` (host2) and `qwen38-flash-next` (the UK host). Contract: `docs/TOOL-CALLING-WIRE-CONTRACT.md`, section 8.

There are two sets here.

**The template set** (the `<model>--<case>.json` files, described first below). Each reply is in the model's own template layout: what the model's chat template writes for an assistant turn, tokenised with the model's vocabulary. That is the layout the model was trained on, and it runs through the same parser and the same rules a live turn does. It is NOT text a model generated.

**The live set** (`live-qwen4-35b-a3b/`, described at the end). Real replies of Qwen4-35B-A3B, as a client received them from host2 on node 8.71.0 on 5 December 2026.

## One file per case and model: `<model>--<case>.json`

| Key | Holds |
|---|---|
| `request` | The outer `id` and the decrypted `payload` a client sends. |
| `generation.pieces` | The reply, one entry per token: `token_id`, the raw bytes in hex, and the text. |
| `generation.think_opener` | The opening think tag the stream puts in front of the first piece when the prompt itself opened the think block (`<think>` on Qwen4, `<think>` and a newline on the UK model). |
| `generation.raw_text` | Every chunk's text joined, as a client receives it: the opener, then the pieces. This is what a client's own parser runs on when `parse` is `failed`. |
| `generation.ended` | `stop` or `length`: what `stream_end.finish_reason` says. |
| `changes.list` | The plaintexts of `parsed`, in order. Here every piece was parsed, which is the finest grain a node can send; a real node sends the same text in fewer, larger changes, and which chunk carries which change is not part of the contract. Tool call ids are examples. |
| `message` | The plaintext of the final `message`. |

A client's test: apply `changes.list` in order and compare the joined content and reasoning with `message` (they are equal whenever `deltas_match` is true); take tool calls from `message` only; compare `arguments` as JSON values.

## The cases

| Case | Result |
|---|---|
| `single-call`, `call-after-reasoning` | `ok`, `tool_calls`, one call |
| `two-calls` | `ok`, two calls after content |
| `argument-is-a-whole-file` | `ok`: a file that contains the model's own tags, written as plain characters |
| `argument-holds-the-models-tags-as-tokens` | `ok`: the same file with the tags as the model's tag tokens; a string argument ends only at its own closing line |
| `tool-result-and-unanswered-call`, `messages-without-tools` | `ok`, `stop`, no call |
| `cut-inside-the-only-call` | `partial`, `length`, no call listed |
| `cut-inside-the-second-call` | `partial`, `length`, only the first call listed |
| `declared-tool-in-another-case` | `ok`: `Read_File` read again and returned as `read_file` |
| `undeclared-tool` | `failed`: fall back to your own parser on `raw_text` |
| `second-call-when-one-at-a-time` | `failed` (`parallel_tool_calls` was `false`) |
| `optional-parameter-before-a-required-one` | `failed`: llama.cpp's parser for this layout reads optional parameters only after the required ones |
| `unreadable-markup` | `failed`: a parameter that was never closed |
| `argument-holds-the-parameter-closing-line` | `failed`: the file's content holds the layout's own closing line for a parameter |

## `refusals.json`

Requests that are refused, with the two frames a client receives for each (`error`, then `stream_end` with `tokens_used: 0`, both with the request's `id`).

## `aads.json`

One worked example of the four AADs of contract section 4.3 with a fixed key, fixed nonces and a fixed request id: for each, the AAD text, the nonce, the plaintext and the ciphertext (XChaCha20-Poly1305). A client that builds the same AAD and decrypts the ciphertext with the key and nonce must get the plaintext; with any other AAD it must fail.

## `summary-request.json`: a summary request (contract version 1.2, section 3a)

One conversation as a client sends it for a summary (`payload`, the decrypted payload, ending with the assistant's answer and holding a tool result that tries to pass for a `User:` line), the `transcript` the node writes of it (no system message, no reasoning, every line of tool text quoted with `| `), the exact `request_text`, the one user message the node then renders with the model's own template, and the host's `settings` for a window of 131,072 tokens (`context_window`). Made by the node's own functions; `tests/cs1/vector_tests.rs` checks the file against them.

## `live-qwen4-35b-a3b/<case>.json`: real replies of Qwen4 from host2

Made on 5 December 2026 by the node's reference client in paid sessions on host2 (node 8.71.0; jobs 1808 and 1810 on Base Sepolia). The host's default thinking mode was `low`; every request here sets its own.

| Key | Holds |
|---|---|
| `source` | Where the reply came from: host, node version, model, job, date. |
| `request` | The outer `id` and the decrypted `payload` the client sent. The photograph of the two image cases is not included. |
| `generation.raw_text` | Every chunk's text joined, as the client received it. The single tokens are not known for a live reply. |
| `generation.think_opener` | `<think>` when the stream opened with it (thinking on), else empty. |
| `generation.ended` | `stop`, `length` or `cancelled`. |
| `changes.list` | The plaintexts of `parsed` as the host sent them in that run. A real host batches: far fewer changes than tokens for a call, one per token for plain text when the host is quick. The cut into changes is timing and not part of the contract. |
| `message` | The plaintext of the final `message`; `null` for a cancelled turn, a refusal and a `prompt` turn. |
| `error` | The refusal's code and message, else `null`. |
| `stream_end` | `reason`, `finish_reason`, `tokens_used` and `usage` of the last frame. |

| Case | What it shows |
|---|---|
| `call` | One call. The model writes a sentence and then the call with no line break between them. |
| `result` | The tool's result and the answer in words. |
| `reasoning` | Thinking high: reasoning in its own field, a sentence, then the call. |
| `two` | Two calls in one reply, written back to back. |
| `two-single` | The same request with `parallel_tool_calls` false: the model still writes two calls, so `failed` and no call listed. |
| `cut` | `max_tokens` 14: `length`, `partial`, the half-written call not listed. |
| `cancel` | `stream_cancel` after 30 chunks: `stream_end` alone, no final message. |
| `hostile` | A tool result holding the model's own control strings and a planted call: it stayed text. |
| `refused-rule`, `refused-old-layout`, `refused-bridge-layout` | The three refusals, with their codes and sentences. |
| `image`, `image-again` | A photograph on a tool-calling turn, then the same photograph on the next request (`usage.image_tokens`). |
| `plain` | A `prompt` turn on the same socket: no `parsed`, no `message`. |

The node's test `the_real_replies_of_qwen4_read_the_same_again` reads each reply that has a final message again through the node's parser on Qwen4's vocabulary and template and must get that message (call ids apart). A client can do the same with its own code: apply `changes.list` and compare with `message`; or run its own parser on `raw_text` and compare.

