# ChatML prompt fixtures: 8.69.0

These files are the exact prompts (bytes, no trailing newline added) that
fabstir-llm-node 8.69.0 renders with `MODEL_CHAT_TEMPLATE=chatml`, one file
per case. They freeze plan decision D5 of
`docs/development/IMPLEMENTATION-QWEN4-HOST2.md`: later trees must render
ChatML byte for byte as 8.69.0 did.

- Captured from commit `afe66d9594c1f468a2f12af6bd57cd04debed708` (v8.69.0,
  branch `feat/ukh1-native-vision`, `src/` unmodified), on 4 December 2026.
- Commands (run from the repository root):
  - `Q4_CAPTURE_FIXTURES=1 timeout 1800 cargo test --test q4_tests -j 4 -- --test-threads=1`
    (every file except `ws_*.txt`, from `tests/q4/chatml_fixtures.rs`)
  - `Q4_CAPTURE_FIXTURES=1 timeout 1800 cargo test --lib -j 4 websocket::handlers::inference -- --test-threads=1`
    (`ws_*.txt`, the WebSocket handler's own formatter, tests at the end of
    `src/api/websocket/handlers/inference.rs`)
- Without `Q4_CAPTURE_FIXTURES=1` the same tests compare against these files
  and report the case name and the first differing byte offset.
- The image cases (`image_*.txt`) hold `<__fabstir_media_FIXTURE__>` where
  the node puts its per-process random media marker; the test makes the same
  substitution before comparing.

**Never regenerate these files from a later tree.** They are the reference
for 8.69.0 itself; a recapture from a changed tree would make the comparison
meaningless. Capture mode refuses to overwrite a fixture whose bytes differ.
If a case is added later, capture only the new file, and say in this README
from which commit it came.
