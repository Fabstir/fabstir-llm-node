# Test vectors for the tool calling wire contract (version 1)

First set, 5 December 2026. Made by the node's own code (`tests/tc1/vectors.rs`) on the vocabularies and chat templates of the two target models: `qwen4-35b-a3b` (host2) and `qwen38-flash-next` (the UK host). Contract: `docs/TOOL-CALLING-WIRE-CONTRACT.md`, section 8.

**What these are, and what they are not yet.** Each reply here is in the model's own template layout: what the model's chat template writes for an assistant turn, tokenised with the model's vocabulary. That is the layout the model was trained on, and it runs through the same parser and the same rules a live turn does. It is not yet text a model generated. Real replies of Qwen4 are added after the first live test on host2, which refuses tools until node 8.71.0 is on it.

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
