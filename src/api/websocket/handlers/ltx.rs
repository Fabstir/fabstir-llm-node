// Copyright (c) 2025 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! Phase 9: encrypted WebSocket handler for LTX 2.3 generation (`ltx_generate`).
//!
//! Mirrors `transcode.rs`: a two-phase reply (an immediate encrypted `ltx_accepted`
//! ack plus a background [`LtxGenerateTask`] that streams encrypted progress and a
//! terminal `ltx_complete`/`ltx_error`). The background task reuses the SAME S5
//! access the transcode spawn uses (`CheckpointManager::get_s5_storage`) and (M1
//! economics) submits one `submitProofOfWork` per clip through the
//! [`ProofSubmit`](crate::ltx::submit::ProofSubmit) seam on `CheckpointManager`,
//! with a pending/deferred race machine on `LtxTracker` so a WS disconnect can
//! never settle the session at 0 tokens under an in-flight proof.

use crate::api::server::ApiServer;
use crate::ltx::attestation::EnvMeta;
use crate::ltx::checks::files::JobFiles;
use crate::ltx::checks::{ContentChecks, JobChecks, Refusal};
use crate::ltx::client::Progress;
use crate::ltx::template::{check_template_rules, Bounds, TemplateEntry};
use crate::ltx::types::{FrameManifest, LtxJob, OutputKind};
use crate::ltx::{attestation, exr, patcher, submit, ComfyClient};
use ethers::types::U256;
use futures::FutureExt;
use rand::RngCore;
use serde_json::{json, Value};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use tokio::sync::{mpsc, OwnedSemaphorePermit};
use tracing::{error, info, warn};

/// Fallback `modelId` until a registered LTX model id is wired (GPU-acceptance).
const ZERO_BYTES32: &str = "0x0000000000000000000000000000000000000000000000000000000000000000";

// ---------------------------------------------------------------------------
// Pure inner-message builders (testable without decryption)
// ---------------------------------------------------------------------------

/// `{type:"ltx_progress", stage, pct, requestId?}`. Stage ∈ generating|encrypting|
/// uploading|finalising.
pub fn ltx_progress_inner(stage: &str, pct: u32, request_id: Option<&str>) -> Value {
    let mut v = json!({ "type": "ltx_progress", "stage": stage, "pct": pct });
    if let Some(r) = request_id {
        v["requestId"] = json!(r);
    }
    v
}

/// `{type:"ltx_complete", outputCID, proofCID, frames:[capabilityCIDs],
/// manifest:{keyless}, billing:{unit, tokens, pricePerToken}, requestId?}`.
pub fn ltx_complete_inner(
    output_cid: &str,
    proof_cid: &str,
    frames: &[String],
    manifest: &FrameManifest,
    tokens: u64,
    price_per_token: &str,
    request_id: Option<&str>,
) -> Value {
    let mut v = json!({
        "type": "ltx_complete",
        "outputCID": output_cid,
        "proofCID": proof_cid,
        "frames": frames,
        "manifest": serde_json::to_value(manifest).unwrap_or_else(|_| json!({})),
        "billing": { "unit": "megapixel-frame", "tokens": tokens, "pricePerToken": price_per_token },
    });
    if let Some(r) = request_id {
        v["requestId"] = json!(r);
    }
    v
}

/// VFX Passes D18: what `run()` does after `finalize_clip`.
#[derive(Debug, Clone, PartialEq)]
pub enum CompletionOutcome {
    /// The plaintext `ltx_complete` frame to encrypt and send (the tracker records the job only on this arm).
    Complete(Value),
    /// Wire code and message; no capabilities leave the node.
    Fail(&'static str, String),
}

/// VFX Passes D18: the whole delivery choice. `finalize` is `finalize_clip`'s result (error text on the upload failure);
/// `reread` is the post-submit session read `run()` makes for relight jobs whose proof did not confirm (`None` = not
/// read). A relight clip is withheld ONLY when the chain shows the session closed AND the proof did not land
/// (`tokens_used < tokens_before + tokens`); an unconfirmed tx may still mine, so every other case delivers.
#[allow(clippy::too_many_arguments)]
pub fn completion_outcome(
    sidecar: Option<&str>,
    finalize: std::result::Result<(String, bool), String>,
    reread: Option<std::result::Result<crate::training::accept::SessionSnapshot, String>>,
    tokens_before: U256,
    tokens: u64,
    output_cid: &str,
    caps: &[String],
    manifest: &FrameManifest,
    price: &str,
    rid: Option<&str>,
) -> CompletionOutcome {
    use crate::training::accept::SessionStatus;
    let (proof_cid, submitted) = match finalize {
        Ok(pair) => pair,
        Err(e) => {
            return CompletionOutcome::Fail(
                "GENERATION_FAILED",
                format!("proof upload failed: {e}"),
            )
        }
    };
    if sidecar == Some("relight") && !submitted {
        match reread {
            None => {
                return CompletionOutcome::Fail(
                    "GENERATION_FAILED",
                    "SESSION_CLOSED: the proof did not confirm and the session was not re-read"
                        .to_string(),
                )
            }
            Some(Ok(snap)) => {
                let landed = snap.tokens_used >= tokens_before.saturating_add(U256::from(tokens));
                if snap.status != SessionStatus::Active && !landed {
                    return CompletionOutcome::Fail(
                        "GENERATION_FAILED",
                        format!(
                            "SESSION_CLOSED: the session is {:?} and this job's proof did not land",
                            snap.status
                        ),
                    );
                }
            }
            // cannot rule out that the user paid: deliver
            Some(Err(_)) => {}
        }
    }
    CompletionOutcome::Complete(ltx_complete_inner(
        output_cid, &proof_cid, caps, manifest, tokens, price, rid,
    ))
}

/// `{type:"ltx_error", error:{code, message}, requestId?}` — an error path carries
/// NO proof (no `proofCID`).
pub fn ltx_error_inner(code: &str, message: &str, request_id: Option<&str>) -> Value {
    let mut v = json!({ "type": "ltx_error", "error": { "code": code, "message": message } });
    if let Some(r) = request_id {
        v["requestId"] = json!(r);
    }
    v
}

// ---------------------------------------------------------------------------
// Encryption envelope (byte-for-byte mirror of transcode; fixed per-handler AAD)
// ---------------------------------------------------------------------------

/// Build an encrypted `encrypted_response` envelope around `inner` with the fixed
/// per-handler AAD `encrypted_ltx_response` (carried in `payload.aadHex`; there is
/// no `message_<index>` AAD in these handlers, exactly like transcode).
pub fn build_encrypted_ltx_response(
    inner: &Value,
    session_key: &[u8; 32],
    session_id: &str,
    message_id: Option<&Value>,
) -> Value {
    let plaintext = serde_json::to_vec(inner).unwrap_or_default();
    let mut nonce = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut nonce);
    let aad = b"encrypted_ltx_response";
    match crate::crypto::encrypt_with_aead(&plaintext, &nonce, aad, session_key) {
        Ok(ciphertext) => {
            let mut msg = json!({
                "type": "encrypted_response",
                "payload": {
                    "ciphertextHex": hex::encode(&ciphertext),
                    "nonceHex": hex::encode(&nonce),
                    "aadHex": hex::encode(aad),
                },
                "session_id": session_id,
            });
            if let Some(mid) = message_id {
                msg["id"] = mid.clone();
            }
            msg
        }
        Err(e) => {
            error!("Failed to encrypt ltx response: {}", e);
            let mut msg = json!({
                "type": "error",
                "code": "ENCRYPTION_FAILED",
                "message": format!("Failed to encrypt response: {}", e),
                "session_id": session_id,
            });
            if let Some(mid) = message_id {
                msg["id"] = mid.clone();
            }
            msg
        }
    }
}

/// What one bounded WebSocket write did. See [`send_ws_frame_bounded`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsWriteOutcome {
    /// The frame reached the socket.
    Sent,
    /// The write errored — the peer has gone.
    Failed,
    /// The write did not complete within the bound — the peer is still
    /// connected but is not reading (OQ-L24).
    TimedOut,
}

impl WsWriteOutcome {
    /// Both abnormal outcomes mean the same thing to the progress drain: stop
    /// draining and drop the receiver, so the generation task's existing
    /// disconnect gates classify the client as gone.
    ///
    /// Breaking on `Failed` only would reopen OQ-L24 exactly, so this is a
    /// method rather than a `== Failed` comparison at the call site.
    pub fn client_is_gone(self) -> bool {
        !matches!(self, WsWriteOutcome::Sent)
    }
}

/// Write one frame to a WebSocket sink, bounded by `write_timeout`.
///
/// **OQ-L24.** The unbounded form (`sink.send(frame).await`) strands session
/// escrow. A client that completes the handshake, holds the socket open and
/// then stops reading TCP closes its receive window, so the write never
/// returns. The LTX progress drain then stops draining its bounded 32-slot
/// channel; the channel fills; and every `send_err`/`send_stage` inside the
/// generation core parks on it. The core never returns, so `catch_unwind`
/// never resolves, the VRAM permit is never released and the single-exit
/// cleanup never runs — the clip's pending proof stays unresolved for the
/// process lifetime, `defer_completion` returns `true` for ever, and the
/// disconnect path returns without `completeSessionJob`. The user then pays an
/// on-chain `triggerSessionTimeout` reclaim to recover their own escrow, and
/// the single generation slot is pinned throughout. No panic is involved and
/// the trigger is entirely client-controlled.
///
/// Bounding the write here fixes every one of the core's terminal sends at
/// once, because it feeds machinery that already exists and is already
/// correct: a broken drain drops `progress_rx`, which makes `progress_tx`
/// fail immediately, which is precisely what `send_stage`'s `false` return
/// and the `client_gone` exit are written to detect.
pub async fn send_ws_frame_bounded<S, M>(
    sink: &mut S,
    frame: M,
    write_timeout: std::time::Duration,
) -> WsWriteOutcome
where
    S: futures::Sink<M> + Unpin,
{
    use futures::SinkExt;
    match tokio::time::timeout(write_timeout, sink.send(frame)).await {
        Ok(Ok(())) => WsWriteOutcome::Sent,
        Ok(Err(_)) => WsWriteOutcome::Failed,
        Err(_elapsed) => WsWriteOutcome::TimedOut,
    }
}

/// How long one WebSocket write may take before the client is treated as gone
/// (`LTX_WS_WRITE_TIMEOUT_SECS`, default 300 s).
///
/// **The bound being finite is the fix; its tightness is not.** Five minutes is
/// deliberately loose because a false positive is expensive and silent: the
/// core's `client_gone` exit sends nothing (the channel is already gone), so a
/// still-connected client simply receives silence, and if the stall lands after
/// `finalize_clip` the proof is already on-chain and the user is billed while
/// the `ltx_complete` frame — the ONLY carrier of the output and capability
/// CIDs — is dropped. Renders run 5–15 minutes, and laptop suspend, a VPN
/// re-key or a helper blocked on a large decode can all stall a legitimate
/// client for a minute or more. Bounding at 300 s still closes the unbounded
/// strand while leaving those survivable.
pub fn ltx_ws_write_timeout() -> std::time::Duration {
    parse_ws_write_timeout(std::env::var("LTX_WS_WRITE_TIMEOUT_SECS").ok().as_deref())
}

/// The parse half of [`ltx_ws_write_timeout`], split out so the DEFAULT is
/// testable without mutating process-global environment.
///
/// The default's *magnitude* is the fix: widening 60 to (say) `u64::MAX`
/// silently restores the unbounded behaviour OQ-L24 describes, so it is pinned
/// by test. `0` is rejected rather than honoured — an operator setting it
/// means "disabled", but as a literal bound it would abort every render at its
/// first progress frame with a 0-token refund.
pub fn parse_ws_write_timeout(raw: Option<&str>) -> std::time::Duration {
    std::time::Duration::from_secs(
        raw.and_then(|v| v.parse().ok())
            .filter(|s| *s > 0)
            .unwrap_or(300),
    )
}

/// Build an encrypted `ltx_error` envelope.
pub fn build_ltx_error(
    code: &str,
    message: &str,
    session_key: &[u8; 32],
    session_id: &str,
    request_id: Option<&str>,
    message_id: Option<&Value>,
) -> Value {
    build_encrypted_ltx_response(
        &ltx_error_inner(code, message, request_id),
        session_key,
        session_id,
        message_id,
    )
}

/// 8.60.6: the template of the last LTX job this node sent to ComfyUI (one LTX generation at a time).
static LAST_LTX_TEMPLATE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// 8.60.6: whether ComfyUI must be emptied before `next` — the first job after start, or a different template. Pure.
pub fn needs_ltx_free(last: Option<&str>, next: &str) -> bool {
    last != Some(next)
}

/// 8.60.6: empty the LTX ComfyUI (`/free`, unload models + free memory) when the template changes, then remember it. A
/// failed or slow `/free` is logged and the job proceeds (at worst as before this release); `LTX_FREE_ON_TEMPLATE_CHANGE=0`
/// turns it off.
async fn free_ltx_on_template_change(client: &crate::ltx::ComfyClient, template_id: &str) {
    if std::env::var("LTX_FREE_ON_TEMPLATE_CHANGE").is_ok_and(|v| v == "0") {
        return;
    }
    let last = LAST_LTX_TEMPLATE.lock().map(|g| g.clone()).unwrap_or(None);
    if needs_ltx_free(last.as_deref(), template_id) {
        let body = serde_json::json!({"unload_models": true, "free_memory": true});
        match tokio::time::timeout(std::time::Duration::from_secs(60), client.free(Some(body)))
            .await
        {
            Ok(Ok(())) => tracing::info!(
                "🧹 LTX ComfyUI emptied before {template_id} (last template: {})",
                last.as_deref().unwrap_or("none")
            ),
            Ok(Err(e)) => {
                tracing::warn!("LTX ComfyUI /free before {template_id} failed: {e:?} — proceeding")
            }
            Err(_) => {
                tracing::warn!("LTX ComfyUI /free before {template_id} timed out — proceeding")
            }
        }
    }
    if let Ok(mut g) = LAST_LTX_TEMPLATE.lock() {
        *g = Some(template_id.to_string());
    }
}

/// Validate job params against the advertised allow-list bounds.
fn validate_bounds(job: &LtxJob, b: &Bounds) -> bool {
    job.frames >= b.frames.min
        && job.frames <= b.frames.max
        && b.fps.contains(&job.fps)
        && b.resolutions.contains(&job.resolution)
}

/// Enforce the clip-duration contract on top of [`validate_bounds`]. The bundle's
/// `frames` min/max and `fps` membership are already checked there; here `frames`
/// must land on an exact whole second at the job's fps and the derived duration
/// must be 5..=15 s. The range is checked on the integer-divided second count
/// FIRST (so a sub-5 s clip reports a duration-range error even when it also fails
/// divisibility), then the exact-whole-second divisibility. `fps == 0` is guarded
/// so this never divides by zero even if a future bounds change lets 0 through.
fn validate_duration(job: &LtxJob) -> Result<(), String> {
    // `duration_secs()` owns the (frames-1)/fps derivation and its zero-guard, so
    // the patcher and this check can never diverge. `None` = zero fps/frames.
    let secs = job
        .duration_secs()
        .ok_or_else(|| format!("invalid frames/fps: frames={}, fps={}", job.frames, job.fps))?;
    if !(5..=15).contains(&secs) {
        return Err(format!(
            "clip duration {secs}s is out of range (must be 5..=15s)"
        ));
    }
    if (job.frames - 1) % job.fps != 0 {
        return Err(format!(
            "frames {} is not a whole number of seconds at {} fps",
            job.frames, job.fps
        ));
    }
    Ok(())
}

/// NM1 D21: the job's LENGTH against its template. `frameGrid` templates take exact
/// LTX frame counts — on the 8k+1 grid (LTX keeps `8·floor((in−1)/8)+1` frames) and
/// within the entry's `maxFrames` — so 25 fps lengths such as 121 (4.8 s) bill
/// exactly what is delivered; every other template, and an unknown one, keeps the
/// whole-second rule. The bundle's frame minimum and maximum are checked earlier by
/// `validate_bounds`, and the fps list by `check_template_rules`: this is length only.
pub fn check_length(entry: Option<&TemplateEntry>, job: &LtxJob) -> Result<(), String> {
    match entry {
        Some(e) if e.frame_grid == Some(true) => {
            let on_grid = job.frames.checked_sub(1).is_some_and(|n| n % 8 == 0);
            if !on_grid {
                return Err(format!(
                    "frames {} is not on LTX's frame grid (8k+1) for {}",
                    job.frames, e.template_id
                ));
            }
            if let Some(max) = e.max_frames {
                if job.frames > max {
                    return Err(format!(
                        "{} frames is over the {max}-frame maximum for {}",
                        job.frames, e.template_id
                    ));
                }
            }
            Ok(())
        }
        _ => validate_duration(job),
    }
}

// ---------------------------------------------------------------------------
// Handler: validate + accept (immediate ack) or reject
// ---------------------------------------------------------------------------

/// Handle an encrypted `ltx_generate` request. Returns `(immediate_ack, optional
/// background task)`. Seam codes: VALIDATION_FAILED, SIDECAR_UNAVAILABLE, CAPACITY,
/// GENERATION_FAILED, TIMEOUT (rate-limit maps to CAPACITY — there is no RATE_LIMIT).
///
/// `client_address` is the connection's authenticated client address (`init_signer`): the key of the content-check
/// cool-down (D13) and the address a refusal is recorded against.
pub async fn handle_encrypted_ltx_generate_from(
    server: &ApiServer,
    decrypted_json: &Value,
    session_key: &[u8; 32],
    session_id: &str,
    job_id: Option<u64>,
    message_id: Option<&Value>,
    client_address: Option<&str>,
) -> (Value, Option<LtxGenerateTask>) {
    let request_id = decrypted_json
        .get("requestId")
        .and_then(|v| v.as_str())
        .map(String::from);
    let rid = request_id.as_deref();
    let reject = |code: &str, msg: &str| -> (Value, Option<LtxGenerateTask>) {
        (
            build_ltx_error(code, msg, session_key, session_id, rid, message_id),
            None,
        )
    };

    // Deserialise the job (ignores extra action/requestId keys).
    let job: LtxJob = match serde_json::from_value(decrypted_json.clone()) {
        Ok(j) => j,
        Err(e) => return reject("VALIDATION_FAILED", &format!("invalid ltx job: {e}")),
    };

    // Rate-limit (maps to CAPACITY).
    // SI1 (SI-D8): counted per job, else per label
    if !server.ltx_rate_limiter().check_rate_limit(&crate::api::session_scope::limiter_key(job_id, session_id)) {
        return reject("CAPACITY", "LTX generation rate limit exceeded");
    }

    // Sidecar availability (the caller hands the spawn a client; here we only gate). VFX Passes D3: this pre-verify
    // gate refuses only when NO sidecar is configured; the family's own client is checked after `store.verify` below.
    if server.get_ltx_client().await.is_none() && server.get_relight_client().await.is_none() {
        return reject("SIDECAR_UNAVAILABLE", "LTX sidecar not configured (503)");
    }

    // Template allow-list pin + bounds.
    let store = match server.get_ltx_template_store().await {
        Some(s) => s,
        None => return reject("VALIDATION_FAILED", "LTX template store not configured"),
    };
    let graph = match store.verify(&job.template_id, &job.template_hash) {
        Ok(g) => g,
        Err(e) => return reject("VALIDATION_FAILED", &format!("template rejected: {e}")),
    };
    if !validate_bounds(&job, &store.bundle().bounds) {
        return reject("VALIDATION_FAILED", "job params out of allow-list bounds");
    }
    // Clip-length contract — enforced after the bundle bounds so fps membership /
    // frame min-max fire first with their own message. Whole seconds (5..=15 s)
    // for most templates; exact LTX frame counts for `frameGrid` ones (D21).
    let entry = store.entry(&job.template_id);
    if let Err(msg) = check_length(entry, &job) {
        return reject("VALIDATION_FAILED", &msg);
    }
    // The template's own rules (D7): its fps list, maxFrames and resolution rule.
    if let Some(e) = entry {
        if let Err(msg) =
            check_template_rules(e, job.resolution.w, job.resolution.h, job.fps, job.frames)
        {
            return reject("VALIDATION_FAILED", &msg);
        }
    }
    // K4 (8.60.7): a fixed-prompt template takes exactly its own prompt — its stored encoding is of that text, and the
    // input commitment carries `job.prompt`.
    if let Err(msg) = crate::ltx::template::check_fixed_prompt(entry, &job.prompt) {
        return reject("VALIDATION_FAILED", &msg);
    }
    // K4 (8.60.7): a chain template's "Previous part" loader must be the input its entry declares `previousPart`.
    if let Err(msg) = patcher::check_previous_part(
        entry
            .map(|e| e.video_semantics.as_slice())
            .unwrap_or_default(),
        &graph,
    ) {
        return reject("VALIDATION_FAILED", &msg);
    }
    // VFX Passes D5 + D3: relight jobs deliver exr-frames only and carry no prompt (both committed on chain), and each
    // family needs its own sidecar — refused here, before any permit, proof-pending mark or deposit is spent.
    let relight = crate::ltx::relight::is_relight(entry);
    if relight {
        if job.output != crate::ltx::types::OutputKind::ExrFrames {
            return reject(
                "VALIDATION_FAILED",
                "relight templates deliver exr-frames only (output must be exr-frames)",
            );
        }
        if !job.prompt.is_empty() {
            return reject("VALIDATION_FAILED", "relight templates take no prompt");
        }
        if server.get_relight_client().await.is_none() {
            return reject(
                "SIDECAR_UNAVAILABLE",
                "relight sidecar not configured (503)",
            );
        }
    } else if server.get_ltx_client().await.is_none() {
        return reject("SIDECAR_UNAVAILABLE", "LTX sidecar not configured (503)");
    }
    // Guide-strength contract: finite, (0, 1]. Enforced BEFORE a slot or the
    // deposit is spent; the patcher separately fails closed when a strength is
    // sent for a template with no guide node, so the knob can never be billed
    // while silently ignored.
    if let Some(s) = job.strength {
        if !s.is_finite() || s <= 0.0 || s > 1.0 {
            return reject(
                "VALIDATION_FAILED",
                &format!("strength {s} is out of range (must be 0 < strength <= 1)"),
            );
        }
    }
    // SM1 (8.60.5): Slow Motion's speed — finite, [0.025, 1.0] (Lightricks' card tests 1.0 down to 0.025), and the job
    // and the pinned graph must agree on whether there is one (`speed_handle_problem`): BEFORE a slot or the deposit.
    if let Some(msg) = crate::ltx::patcher::speed_range_problem(job.speed) {
        return reject("VALIDATION_FAILED", &msg);
    }
    if let Some(graph) = store.graph(&job.template_id) {
        if let Some(msg) =
            crate::ltx::patcher::speed_handle_problem(&graph, &job.template_id, job.speed)
        {
            return reject("VALIDATION_FAILED", &msg);
        }
    }
    // CrossView camera ranges: the trained yellow-zone envelope (Cseti's card;
    // the green zone is azimuth +/-45, elevation +30/-15 — we allow out to the
    // yellow edge and no further). Enforced BEFORE any slot or deposit is
    // spent; the patcher separately fail-closes on templates with no camera.
    for (name, v, lo, hi) in [
        ("azimuth", job.azimuth, -65.0, 65.0),
        ("elevation", job.elevation, -25.0, 40.0),
        ("distance", job.distance, 0.5, 2.0),
    ] {
        if let Some(v) = v {
            if !v.is_finite() || v < lo || v > hi {
                return reject(
                    "VALIDATION_FAILED",
                    &format!("{name} {v} is out of range (must be {lo}..={hi})"),
                );
            }
        }
    }

    // Input-image validation (M1a), fail-closed BEFORE a slot is spent. The
    // template's `imageInputs` is the commitment format selector: the job MUST
    // carry exactly that many images (0 for t2v). Each image's size is checked
    // from the capability CID's own length field — parse only, NO network fetch —
    // so an oversize image is rejected without a wasted portal GET.
    if let Err(msg) = validate_input_cids(
        &job.template_id,
        "image",
        "imageMaxBytes",
        job.images.as_deref().unwrap_or_default(),
        store.image_inputs(&job.template_id).unwrap_or(0),
        store.bundle().bounds.image_max_bytes,
    ) {
        return reject("VALIDATION_FAILED", &msg);
    }
    // Input-video validation (BL3): same gate, `videoInputs` is the v3 commitment
    // selector. Deep-conform jobs (v8.44.0) carry an EXR tar in videos[0], which
    // dwarfs the mp4 bound by design — they are sized against the bundle's
    // `deepVideoMaxBytes` instead, whose serde default of 0 makes every deep job
    // fail closed against a bundle that predates the deep wire.
    let (video_bound_key, video_bound) = if job.input_wire.is_some() {
        (
            "deepVideoMaxBytes",
            store.bundle().bounds.deep_video_max_bytes,
        )
    } else {
        ("videoMaxBytes", store.bundle().bounds.video_max_bytes)
    };
    if let Err(msg) = validate_input_cids(
        &job.template_id,
        "video",
        video_bound_key,
        job.videos.as_deref().unwrap_or_default(),
        store.video_inputs(&job.template_id).unwrap_or(0),
        video_bound,
    ) {
        return reject("VALIDATION_FAILED", &msg);
    }

    // Patch scalar params into the pinned graph (substitution only). Image/video
    // inputs (LoadImage/LoadVideo) are patched post-accept in the spawn, once the
    // inputs are fetched from S5 and uploaded to ComfyUI (they need the stored
    // filenames).
    let patch_opts = patcher::PatchOptions {
        prompt_required: entry.and_then(|e| e.fixed_prompt.as_ref()).is_none(),
        previous_part_samples: None,
    };
    let patched_graph = match patcher::patch_with(&graph, &job, &[], &[], &patch_opts) {
        Ok(g) => g,
        Err(e) => return reject("VALIDATION_FAILED", &format!("patch failed: {e}")),
    };

    // AP2 (D8b): core `SaveVideo` writes the prompt and graph into the mp4 unless ComfyUI runs with
    // `--disable-metadata`; the node's leak guard would then refuse the clip AFTER the GPU run. Check first.
    if crate::ltx::provenance::graph_uses_save_video(&graph) && !relight {
        let probe = match server.get_ltx_client().await {
            Some(c) => c.metadata_disabled().await,
            None => Err("LTX sidecar not configured".to_string()),
        };
        match probe {
            Ok(true) => {}
            Ok(false) => {
                return reject(
                    "CAPACITY",
                    "COMFY_METADATA_ON: ComfyUI must run with --disable-metadata for this template",
                )
            }
            Err(e) => return reject("CAPACITY", &format!("COMFY_METADATA_UNVERIFIED: {e}")),
        }
    }
    // K4 (8.60.7): every stored prompt encoding the template loads must be on this host BEFORE accept — a missing file
    // would only fail when ComfyUI queues the graph, after the deposit was locked. Unverifiable counts as missing.
    let stored = patcher::stored_conditioning_files(&graph);
    if !stored.is_empty() {
        let have = match server.get_ltx_client().await {
            Some(c) => c.conditioning_files().await.map_err(|e| e.to_string()),
            None => Err("LTX sidecar not configured".to_string()),
        };
        match have {
            Ok(have) => {
                if let Some(missing) = stored.iter().find(|f| !have.contains(f)) {
                    return reject(
                        "CAPACITY",
                        &format!("STORED_ENCODING_MISSING: {missing} is not on this host"),
                    );
                }
            }
            Err(e) => return reject("CAPACITY", &format!("STORED_ENCODING_UNVERIFIED: {e}")),
        }
    }

    // VFX Passes D3: relight jobs use RELIGHT_JOB_TIMEOUT_SECS (via AdmitCfg) for `watch`.
    let timeout_secs = if relight {
        server.admit_cfg().await.watch_timeout_secs
    } else {
        std::env::var("LTX_JOB_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1800)
    };

    // Content checks (D2): the instant gates, immediately before the slot is taken and so before the signer
    // reservation. In-memory only (the breaker and the cool-down): this handler is awaited inline in the WebSocket
    // loop, so nothing here may wait.
    if let Err(Refusal { code, message }) = server
        .content_checks()
        .pre_accept(client_address, session_id)
    {
        return reject(code, &message);
    }

    // VRAM admission — hold the owned permit for the job's lifetime.
    let permit = match server.ltx_semaphore().try_acquire_owned() {
        Ok(p) => p,
        Err(_) => return reject("CAPACITY", "all generation slots are in use"),
    };

    // AP2 (D10): reserve the manifest slot(s) BEFORE any GPU time — the pre-flight — but only once a slot is
    // free (a busy-GPU retry loop must not burn the signer's reservation budget); before the pending mark, so a
    // failed reserve needs no unmark (the permit drops with the reject). No signer, no class, or a
    // refusal means no job: an output this node cannot mark is never generated.
    let provenance = {
        let Some(rt) = server.provenance().await else {
            return reject(
                "CAPACITY",
                "PROVENANCE_UNAVAILABLE: this node cannot mark outputs",
            );
        };
        let Some(row) = fabstir_provenance::class::lookup(&job.template_id) else {
            return reject("VALIDATION_FAILED", "template has no provenance class");
        };
        let formats = match crate::ltx::provenance::ingredient_formats(row, &job) {
            Ok(f) => f,
            Err(e) => return reject("VALIDATION_FAILED", &e.to_string()),
        };
        let req = fabstir_provenance::contract::ReserveRequest {
            template_id: job.template_id.clone(),
            bundle_version: store.bundle().allow_list_version,
            node_version: crate::version::VERSION.to_string(),
            slots: fabstir_provenance::contract::Slots {
                mp4: 1,
                sequence: crate::ltx::provenance::wants_sequence(row, &job, relight) as u8,
            },
            // the job deadline plus the upload and signing tail (D10's retry window), plus the longest this
            // job's content checks can take: time spent checking must not eat the signing tail
            deadline_secs: reservation_deadline_secs(
                timeout_secs,
                server.content_checks().max_check_secs(),
            ),
        };
        match rt.signer.reserve(&req).await {
            Ok(reservation) => crate::ltx::provenance::Grant {
                reservation,
                formats,
                row,
                runtime: rt,
            },
            Err(e) => return reject("CAPACITY", &format!("PROVENANCE_UNAVAILABLE: {e}")),
        }
    };

    // M1 economics: mark the clip's proof PENDING at accept — HERE in the
    // handler, not the detached spawn body, which would leave an accept→spawn
    // gap a disconnect could settle through (0-token settle under a rendering
    // clip). Sessionless requests and cm-less nodes (tests) mark nothing. Also
    // cancels a stale deferral on a reconnected session (see LtxTracker).
    // ATOMIC accept gate: the mark fails while a completeSessionJob dispatched
    // within the latch window is in flight (disconnect + fast reconnect) — a
    // clip accepted mid-completion would be settled under (proof reverts, clip
    // delivers free, session dead). Maps to CAPACITY (retryable; the latch
    // self-expires). The permit drops with the reject.
    let latch = std::time::Duration::from_secs(crate::ltx::billing::COMPLETING_LATCH_SECS);
    let pending_marked = match job_id {
        Some(jid) if server.get_checkpoint_manager().await.is_some() => {
            if !server.ltx_tracker().mark_proof_pending(jid, latch).await {
                return reject("CAPACITY", "session settlement in progress — retry shortly");
            }
            true
        }
        _ => false,
    };

    // Accept.
    server
        .ltx_rate_limiter()
        .record_request(&crate::api::session_scope::limiter_key(job_id, session_id));
    let allow_list_version = store.bundle().allow_list_version;
    let sidecar = entry.and_then(|e| e.sidecar.clone());

    let mut ack_inner = json!({
        "type": "ltx_accepted",
        "status": "processing",
        "sessionId": session_id,
        "allowListVersion": allow_list_version,
    });
    if let Some(r) = rid {
        ack_inner["requestId"] = json!(r);
    }
    let ack = build_encrypted_ltx_response(&ack_inner, session_key, session_id, message_id);

    let deep_total_cap = store.bundle().bounds.deep_video_max_bytes;
    let task = LtxGenerateTask {
        deep_total_cap,
        job,
        patched_graph,
        request_id,
        allow_list_version,
        timeout_secs,
        job_id,
        permit,
        pending_marked,
        panic_seam: None,
        sidecar,
        provenance: Some(provenance),
        client_address: client_address.map(str::to_string),
    };
    (ack, Some(task))
}

/// [`handle_encrypted_ltx_generate_from`] without a client address (the cool-down then keys on the session).
pub async fn handle_encrypted_ltx_generate(
    server: &ApiServer,
    decrypted_json: &Value,
    session_key: &[u8; 32],
    session_id: &str,
    job_id: Option<u64>,
    message_id: Option<&Value>,
) -> (Value, Option<LtxGenerateTask>) {
    handle_encrypted_ltx_generate_from(
        server,
        decrypted_json,
        session_key,
        session_id,
        job_id,
        message_id,
        None,
    )
    .await
}

// ---------------------------------------------------------------------------
// Background generation task
// ---------------------------------------------------------------------------

/// Accepted-but-not-yet-run generation. Holds the VRAM `permit` until the spawned
/// task finishes.
pub struct LtxGenerateTask {
    pub job: LtxJob,
    pub patched_graph: crate::ltx::Graph,
    pub request_id: Option<String>,
    pub allow_list_version: u32,
    /// The bundle's deepVideoMaxBytes at accept — enforced as the RUNNING
    /// total across fetched deep frames (the manifest itself is tiny; the
    /// pre-accept CID length check only sees the manifest).
    pub deep_total_cap: u64,
    pub timeout_secs: u64,
    pub job_id: Option<u64>,
    pub permit: OwnedSemaphorePermit,
    /// The handler marked `mark_proof_pending(job_id)` at accept. The spawn's
    /// single-exit cleanup resolves it; if the caller DROPS this task without
    /// spawning it, the caller must `mark_proof_forfeited(job_id)` first.
    pub pending_marked: bool,
    /// TEST SEAM (A.0) — the accept path always constructs this `None` and
    /// nothing in `src/` ever produces a `Some`. It makes the panic-safety path
    /// (DL16(a): `catch_unwind` → terminal frame → [`finish_ltx_task`])
    /// exercisable from an integration crate without a live ComfyUI/S5 harness.
    /// It exists because `tests/ltx_api_tests.rs` is a separate crate that can
    /// see neither `pub(crate)` items nor `#[cfg(test)]` code, so the seam must
    /// be plain `pub` or the test cannot compile.
    #[doc(hidden)]
    pub panic_seam: Option<LtxPanicSeam>,
    /// VFX Passes D3: the verified template's sidecar family (`Some("relight")` routes to the relight client).
    pub sidecar: Option<String>,
    /// AP2: the job's reservation + runtime. `None` only in tests that build a task by hand: `run` then
    /// fails closed before uploading anything.
    pub provenance: Option<crate::ltx::provenance::Grant>,
    /// Content checks (D13): the connection's authenticated client address (`None` in tests and for callers
    /// without one; the cool-down then keys on the session).
    pub client_address: Option<String>,
}

/// Which panic [`LtxGenerateTask::run`]'s core injects at entry. Test-only;
/// see [`LtxGenerateTask::panic_seam`].
///
/// Two variants because the cleanup's forfeit decision turns on
/// `pending_resolved`, and the two sides of that branch are otherwise
/// indistinguishable from a test: both real `pending_resolved = true`
/// assignments sit after `finalize_clip` has been REACHED (its `Ok` arm and its
/// proof-upload-failure `Err` arm), which needs the live ComfyUI + S5 harness
/// deferred to Phase B2.0.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LtxPanicSeam {
    /// Panic with the clip's proof still UNRESOLVED — an exit before
    /// `finalize_clip`. The cleanup must forfeit the pending proof.
    BeforeResolve,
    /// Mark the clip's proof resolved exactly as the `finalize_clip` arms do,
    /// then panic. The cleanup must NOT forfeit it a second time, or it would
    /// consume a CONCURRENT clip's pending mark and let the disconnect path
    /// settle the session under that clip's in-flight proof.
    AfterResolve,
}

/// The LTX generation task's SINGLE-EXIT cleanup — every exit of
/// [`LtxGenerateTask::run`]'s core funnels through here, including (since
/// DL16(a)) a caught panic.
///
/// (a) An exit before `finalize_clip` leaves the clip's pending unresolved:
///     forfeit it (no work delivered ⇒ that clip settles at 0 — correct).
/// (b) If a disconnect deferred completion and no proof is pending any more,
///     THIS task owns `completeSessionJob`: wait out the dispute window since
///     the last landed proof (a host caller reverts "Dispute wait" inside it),
///     then complete — one belt-and-braces retry (cm may also retry
///     internally). PEEK (read-only) before the sleep, TAKE only at wake: a
///     clip accepted on a reconnected session mid-sleep clears the flag at
///     accept, so the take fails and completion ownership moves to that clip's
///     own lifecycle — never settle under it.
///
/// Extracted (A.0) so the already-resolved path is unit-testable without a
/// live render; plain `pub` for the same integration-crate visibility reason as
/// [`LtxGenerateTask::panic_seam`].
pub async fn finish_ltx_task(
    server: &ApiServer,
    job_id: Option<u64>,
    pending_marked: bool,
    pending_resolved: bool,
) {
    let Some(jid) = job_id else {
        return;
    };
    if pending_marked && !pending_resolved {
        server.ltx_tracker().mark_proof_forfeited(jid).await;
    }
    if !server.ltx_tracker().deferred_idle(jid).await {
        return;
    }
    let Some(cm) = server.get_checkpoint_manager().await else {
        error!("LTX job {jid}: completion deferred but no checkpoint manager");
        return;
    };
    let window =
        cm.dispute_window_secs() + crate::contracts::checkpoint_manager::DISPUTE_WINDOW_BUFFER_SECS;
    let wait = server.ltx_tracker().proof_wait_remaining(jid, window).await;
    if !wait.is_zero() {
        info!(
            "LTX job {jid}: deferred completion waiting {}s dispute window",
            wait.as_secs()
        );
        tokio::time::sleep(wait).await;
    }
    // The take also SETS the completing latch (same lock): accepts are
    // rejected while the completion runs.
    if !server.ltx_tracker().take_deferred_if_idle(jid).await {
        info!("LTX job {jid}: deferred completion ownership moved to a newer clip — skipping");
        return;
    }
    info!("LTX job {jid}: running deferred session completion");
    // complete_session_job's error is a non-Send Box<dyn Error>: stringify
    // before holding it across an await.
    let first = cm
        .complete_session_job_because(jid, crate::api::session_settled::reason::LTX_FINISHED)
        .await
        .map_err(|e| e.to_string());
    if let Err(e) = first {
        warn!("LTX job {jid}: deferred completion failed ({e}); retrying once after {window}s");
        tokio::time::sleep(std::time::Duration::from_secs(window)).await;
        // Atomically re-latch for the retry; false = a newer clip owns
        // completion now.
        if !server.ltx_tracker().mark_completing_if_idle(jid).await {
            info!(
                "LTX job {jid}: a newer clip is in flight — abandoning the completion retry to \
                 its lifecycle"
            );
            return;
        }
        let retry = cm
            .complete_session_job_because(jid, crate::api::session_settled::reason::LTX_FINISHED)
            .await
            .map_err(|e| e.to_string());
        if let Err(e2) = retry {
            error!("LTX job {jid}: deferred completion retry failed: {e2}");
        }
    }
}

async fn send_stage(
    tx: &mpsc::Sender<Value>,
    stage: &str,
    pct: u32,
    key: &[u8; 32],
    sid: &str,
    rid: Option<&str>,
) -> bool {
    let m = build_encrypted_ltx_response(&ltx_progress_inner(stage, pct, rid), key, sid, None);
    tx.send(m).await.is_ok()
}

async fn send_err(
    tx: &mpsc::Sender<Value>,
    code: &str,
    msg: &str,
    key: &[u8; 32],
    sid: &str,
    rid: Option<&str>,
) {
    let _ = tx
        .send(build_ltx_error(code, msg, key, sid, rid, None))
        .await;
}

fn env_or(key: &str) -> String {
    std::env::var(key).unwrap_or_default()
}

/// The base URL the input-image ciphertext is fetched from. This is the LOCAL S5
/// BRIDGE (`ENHANCED_S5_URL`, default `http://localhost:5522`), whose
/// `GET /s5/blob/{cid}` route resolves the blob over the S5 protocol
/// (`downloadByCID`, P2P) — the same transport the node's uploads and the
/// transcoder's client-source downloads already use. A raw portal HTTP GET is NOT
/// a supported transport (it 500s even for blobs that exist), so we go through the
/// bridge's real S5 client. NOTE (deploy): the bridge must peer with the portal
/// the client uploads to (`S5_INITIAL_PEERS` must include the
/// `s5.platformlessai.ai` P2P node) so it can pull a client blob on demand.
fn s5_blob_source_url() -> String {
    std::env::var("ENHANCED_S5_URL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "http://localhost:5522".to_string())
}

/// Pre-accept gate for one media kind (M1a images / BL3 videos), fail-closed
/// BEFORE a slot is spent: count == the template's selector (`imageInputs`/
/// `videoInputs` — also the commitment format selector), a missing size bound
/// rejects (unset must NOT mean "unlimited": that would re-open an unbounded
/// fetch on a client-influenced size), and each capability CID's own claimed
/// length is checked — parse only, NO network fetch.
fn validate_input_cids(
    template_id: &str,
    kind: &str,
    bound_name: &str,
    cids: &[String],
    expected: u32,
    max_bytes: u64,
) -> Result<(), String> {
    if cids.len() != expected as usize {
        return Err(format!(
            "template {:?} expects {} input {}(s), got {}",
            template_id,
            expected,
            kind,
            cids.len()
        ));
    }
    if !cids.is_empty() && max_bytes == 0 {
        return Err(format!(
            "template accepts {kind}s but no {bound_name} bound is configured"
        ));
    }
    for cid in cids {
        let env = crate::ltx::input_image::parse_capability_cid(cid)
            .map_err(|e| format!("invalid {kind} capability CID: {e}"))?;
        if env.plaintext_len as u64 > max_bytes {
            return Err(format!(
                "input {} is {} bytes, exceeds {} {}",
                kind, env.plaintext_len, bound_name, max_bytes
            ));
        }
    }
    Ok(())
}

/// The signer reservation's lifetime: the job deadline, the 900 s upload and signing tail, and the longest the
/// job's content checks can take (0 with checks `off`), capped at the signer contract's maximum.
pub fn reservation_deadline_secs(timeout_secs: u64, max_check_secs: u64) -> u64 {
    timeout_secs
        .saturating_add(900)
        .saturating_add(max_check_secs)
        .min(fabstir_provenance::contract::MAX_DEADLINE_SECS)
}

/// How long a job has been WORKING: wall time less the time it spent in content checks. The relight whole-job
/// deadline (2700 s) is a measure of rendering and delivery, so check time is not held against it.
pub fn work_elapsed(
    elapsed: std::time::Duration,
    check_time: std::time::Duration,
) -> std::time::Duration {
    elapsed.saturating_sub(check_time)
}

/// One staged input: fetch + integrity-check + decrypt the capability CID from
/// the S5 portal, run the kind-specific plaintext check, upload to ComfyUI under
/// the content-addressed name (`keccak256(plaintext)` ⇒ stable under
/// `overwrite`). Returns (stored name, plaintext keccak) — the commitment input.
///
/// Content checks (D6): the awaited check runs between the fetch and the upload, after the cheap checks; the
/// upload takes the token it mints, so a refused or unchecked input never reaches the renderer.
async fn stage_input(
    client: &ComfyClient,
    blob_source: &str,
    cid: &str,
    kind: &str,
    ext: &str,
    mut check: impl FnMut(&[u8]) -> Result<(), String>,
    cc: &mut CheckCtx<'_>,
) -> Result<(String, [u8; 32]), InputFail> {
    let (hash, plaintext) = crate::ltx::input_image::fetch_image_hash(blob_source, cid)
        .await
        .map_err(|e| format!("input {kind} fetch failed: {e}"))?;
    check(&plaintext)?;
    let checked = if kind == "image" {
        cc.checks.check_still(cc.job, &plaintext).await?
    } else {
        cc.checks.check_clip(cc.job, &plaintext).await?
    };
    // recorded (and held) BEFORE the upload: a job ending on another slot must not delete this file in between
    let wanted = format!("{}.{ext}", hex::encode(hash));
    cc.checks.note_input(cc.files, cc.relight, &wanted);
    let name = client
        .upload_input(&wanted, plaintext, checked)
        .await
        .map_err(|e| format!("input {kind} upload failed: {e}"))?;
    // the renderer is authoritative on the stored name
    cc.checks.note_input(cc.files, cc.relight, &name);
    Ok((name, hash))
}

/// The content-check side of input staging: the checker, the job's check budget, and the record of what the job
/// puts on the renderer's disk (deleted at job end, D9).
struct CheckCtx<'a> {
    checks: &'a ContentChecks,
    job: &'a mut JobChecks,
    files: &'a mut JobFiles,
    relight: bool,
}

/// Why staging the inputs ended the job: the wire code and its message. Every pre-existing failure is a plain
/// message and keeps `GENERATION_FAILED`; a content-check refusal carries its own code (D10).
struct InputFail {
    code: &'static str,
    message: String,
}

impl From<String> for InputFail {
    fn from(message: String) -> Self {
        InputFail {
            code: "GENERATION_FAILED",
            message,
        }
    }
}

impl From<Refusal> for InputFail {
    fn from(r: Refusal) -> Self {
        InputFail {
            code: r.code,
            message: r.message,
        }
    }
}

/// Resolve a conditioned job's inputs (M1a images + BL3 videos). For each
/// ordered capability CID: fetch + integrity-check + decrypt it from the S5
/// portal, upload the plaintext to ComfyUI under a content-addressed name
/// (`keccak256(plaintext)` ⇒ stable under `overwrite`), and record
/// `keccak256(plaintext)` into `image_hashes`/`video_hashes` (the v2/v3
/// commitment inputs). Finally patch the `LoadImage`/`LoadVideo` nodes with the
/// stored names. A t2v job (no inputs) returns the graph untouched and leaves
/// both hash vecs empty. Pre-accept validation has already checked the counts
/// and per-input sizes, so any failure here is post-accept (`GENERATION_FAILED`).
/// The control-video plaintext gate, run on the decrypted bytes BEFORE any
/// ComfyUI upload or GPU work: (1) the bundle's `videoFormats` is `["mp4"]` —
/// enforce the container (an ISO BMFF file has "ftyp" at offset 4; the
/// capability CID itself carries no format, so this is the earliest the node
/// can check it); (2) the clip's own sample count must be AT LEAST the billed
/// count minus one (the conform ±1: content-true fps·d vs billed fps·d+1) —
/// an under-length clip would render fewer frames than billed (overbilling).
/// Over-length clips are accepted as of v8.36.1: both pinned-graph families
/// crop server-side by construction (the BL4 trio's `VHS_LoadVideo` carries
/// `frame_load_cap` patched to the billed count; iclora's `Video Slice` takes
/// the first `duration` seconds), so extra footage cannot inflate the rendered
/// count — this lets clients submit an off-grid-length clip (e.g. 14.76 s)
/// against the rounded-down whole-second job without client-side re-encoding.
/// The clip's fps must still match the job exactly (conditioning + output
/// timing derive from it); the TS helper enforces that via ffprobe.
pub fn check_control_video(plaintext: &[u8], billed_frames: u32) -> Result<(), String> {
    check_control_video_exact(plaintext, billed_frames, false).map(|_| ())
}

/// NM1 D3: does the exact control-length rule apply? Only where the template caps
/// the control clip at the billed frames (`exactControl`) AND LTX can deliver every
/// billed frame — `(billed − 1) % 8 == 0`, since LTX keeps `8·floor((in−1)/8)+1`.
pub fn exact_applies(exact_control: bool, billed: u32) -> bool {
    exact_control && billed.checked_sub(1).is_some_and(|n| n % 8 == 0)
}

/// [`check_control_video`] with the D3 rule: when `exact`, the clip must carry
/// AT LEAST the billed frame count (a clip one short would deliver one frame
/// short of what was billed); otherwise today's billed − 1 floor applies.
/// Returns the clip's sample count (K4: a chained part's "Previous part" loader is set from it).
pub fn check_control_video_exact(
    plaintext: &[u8],
    billed_frames: u32,
    exact: bool,
) -> Result<u64, String> {
    if plaintext.len() < 12 || &plaintext[4..8] != b"ftyp" {
        return Err("input video is not an mp4 (ISO BMFF) container".to_string());
    }
    let samples = crate::ltx::mp4::video_sample_count(plaintext).map_err(|e| {
        format!("input video frame count unreadable ({e}) — refusing unbounded render")
    })?;
    let billed = u64::from(billed_frames);
    let need = if exact {
        billed
    } else {
        billed.saturating_sub(1)
    };
    if samples < need {
        return Err(format!(
            "control video has {samples} frame(s) but the job bills {billed} — \
             the clip must carry at least {need} frame(s) at the job's fps"
        ));
    }
    Ok(samples)
}

#[allow(clippy::too_many_arguments)]
async fn prepare_inputs(
    client: &ComfyClient,
    job: &LtxJob,
    graph: crate::ltx::Graph,
    image_hashes: &mut Vec<[u8; 32]>,
    video_hashes: &mut Vec<[u8; 32]>,
    deep_total_cap: u64,
    exact: bool,
    prompt_required: bool,
    cc: &mut CheckCtx<'_>,
) -> Result<crate::ltx::Graph, InputFail> {
    let images = job.images.as_deref().unwrap_or_default();
    let videos = job.videos.as_deref().unwrap_or_default();
    if images.is_empty() && videos.is_empty() {
        return Ok(graph);
    }
    let blob_source = s5_blob_source_url();
    let mut image_names = Vec::with_capacity(images.len());
    for cid in images {
        let (name, hash) =
            stage_input(client, &blob_source, cid, "image", "png", |_| Ok(()), cc).await?;
        image_names.push(name);
        image_hashes.push(hash);
    }
    let mut video_names = Vec::with_capacity(videos.len());
    let mut video_samples: Vec<u64> = Vec::with_capacity(videos.len());
    let mut silent_videos: Vec<String> = Vec::new();
    if job.input_wire.is_some() {
        // Deep-conform wire, transport v2 (v8.44.2): videos[0] decrypts to a
        // small JSON manifest listing per-frame capability CIDs in delivery
        // order (the tar transport died on the helper's 32 MiB s5.js blob
        // cap). Fetch the manifest, then each frame: EXR magic + per-frame
        // cap + RUNNING total against the bundle's deepVideoMaxBytes, staged
        // into one content-addressed ComfyUI subfolder under NODE-generated
        // sequential names (client names are never trusted; array order IS
        // delivery order). The commitment binds keccak256(manifest plaintext);
        // capability CIDs embed each frame's own plaintext hash, so the
        // frames are bound transitively through the pinned list.
        let cid = videos
            .first()
            .ok_or_else(|| "deep job carries no videos[0]".to_string())?;
        let (hash, manifest) = crate::ltx::input_image::fetch_image_hash(&blob_source, cid)
            .await
            .map_err(|e| format!("deep manifest fetch failed: {e}"))?;
        let frame_cids = crate::ltx::deep_input::parse_deep_manifest(&manifest, job.frames)
            .map_err(|e| format!("deep input rejected: {e}"))?;
        let sub = hex::encode(&hash[..16]);
        // recorded BEFORE the first frame is uploaded: if a later frame is refused, the frames already uploaded
        // are deleted with the folder at job end (D6)
        cc.checks.note_input_dir(cc.files, cc.relight, &sub);
        let scene_linear = job.input_wire == Some(crate::ltx::types::InputWire::ExrseqLinear);
        let mut total: u64 = 0;
        for (i, frame_cid) in frame_cids.iter().enumerate() {
            let (_, plaintext) = crate::ltx::input_image::fetch_image_hash(&blob_source, frame_cid)
                .await
                .map_err(|e| format!("deep frame {i} fetch failed: {e}"))?;
            crate::ltx::deep_input::check_deep_frame(i, &plaintext)?;
            total += plaintext.len() as u64;
            if total > deep_total_cap {
                return Err(format!(
                    "deep conform exceeds deepVideoMaxBytes ({deep_total_cap}) at frame {i} — refusing"
                )
                .into());
            }
            // D6: sampled frames are judged as stills before THIS frame is uploaded
            let checked = cc
                .checks
                .check_deep_frame(
                    cc.job,
                    i,
                    frame_cids.len(),
                    job.fps,
                    scene_linear,
                    &plaintext,
                )
                .await?;
            client
                .upload_input_in(
                    Some(&sub),
                    &format!("frame_{:05}.exr", i + 1),
                    plaintext,
                    checked,
                )
                .await
                .map_err(|e| format!("deep frame {i} upload failed: {e}"))?;
        }
        video_names.push(sub);
        video_hashes.push(hash);
    } else {
        for cid in videos {
            // NM1 D23: can this clip's audio pass through the pinned graphs? Read on the same
            // plaintext as the control gate; an unreadable audio walk counts as "cannot" (the
            // pass-through is dropped, never a refusal — Jules: no error in any mode).
            let mut keep_audio = false;
            let mut samples = 0u64;
            let (name, hash) = stage_input(
                client,
                &blob_source,
                cid,
                "video",
                "mp4",
                |plaintext| {
                    samples = check_control_video_exact(plaintext, job.frames, exact)?;
                    keep_audio =
                        crate::ltx::mp4::audio_passthrough_ok(plaintext).unwrap_or_else(|e| {
                            warn!(
                                "control clip audio unreadable ({e}) — dropping its pass-through"
                            );
                            false
                        });
                    Ok(())
                },
                cc,
            )
            .await?;
            if !keep_audio {
                silent_videos.push(name.clone());
            }
            video_samples.push(samples);
            video_names.push(name);
            video_hashes.push(hash);
        }
    }
    // K4: a chained part's "Previous part" loader reads the last frames of the video it binds.
    let opts = patcher::PatchOptions {
        prompt_required,
        previous_part_samples: patcher::previous_part_index(&graph)
            .and_then(|i| video_samples.get(i).copied()),
    };
    let patched = patcher::patch_with(&graph, job, &image_names, &video_names, &opts)
        .map_err(|e| format!("input patch failed: {e}"))?;
    // D23: AFTER patch (it matches the staged names `patch` wrote into the loaders).
    Ok(patcher::drop_silent_audio(&patched, &silent_videos)
        .map_err(|e| format!("input patch failed: {e}"))?)
}

impl LtxGenerateTask {
    /// Submit the pinned graph to ComfyUI, stream progress, then run the EXR
    /// pipeline (collect → encrypt+upload → manifest → attestation) over the same
    /// S5 access transcode uses, ending in an encrypted `ltx_complete` (or
    /// `ltx_error`, which submits NO proof).
    pub fn spawn(
        self,
        client: Arc<ComfyClient>,
        session_key: [u8; 32],
        session_id: String,
        server: Arc<ApiServer>,
        progress_tx: mpsc::Sender<Value>,
    ) {
        tokio::spawn(self.run(client, session_key, session_id, server, progress_tx));
    }

    /// The body [`Self::spawn`] detaches. Kept awaitable and plain `pub` (A.0)
    /// so an integration crate can drive one full generation lifecycle to
    /// completion deterministically — `spawn` discards its `JoinHandle`, so a
    /// test driven through it can only poll.
    ///
    /// NOT CANCELLATION-SAFE: dropping this future part-way (a `select!` arm, a
    /// `tokio::time::timeout`, a cancelled parent task) skips the single-exit
    /// cleanup entirely and strands the clip's pending proof — the very failure
    /// this task's structure exists to prevent. Production must go through
    /// [`Self::spawn`], which detaches it onto its own task.
    pub async fn run(
        self,
        client: Arc<ComfyClient>,
        session_key: [u8; 32],
        session_id: String,
        server: Arc<ApiServer>,
        progress_tx: mpsc::Sender<Value>,
    ) {
        let LtxGenerateTask {
            job,
            patched_graph,
            request_id,
            allow_list_version: _,
            deep_total_cap,
            timeout_secs,
            job_id,
            permit,
            pending_marked,
            panic_seam,
            sidecar,
            provenance,
            client_address,
        } = self;
        // VFX Passes: the whole-job deadline runs from here (D3); relight jobs take the relight-only paths below.
        let started = std::time::Instant::now();
        let relight_route = crate::ltx::relight::RelightRoute::of(sidecar.as_deref());
        let is_relight = relight_route.is_some();
        let admit_cfg = server.admit_cfg().await;
        // This block is a no-op scope kept deliberately: it was the body of the
        // old `tokio::spawn(async move { … })`, and preserving it keeps A.0's
        // diff to the extraction itself rather than re-indenting ~490 lines of
        // a live billing path.
        {
            let _permit = permit; // hold the VRAM slot for the whole job
            let rid = request_id.as_deref();
            let (key, sid) = (&session_key, session_id.as_str());
            // Set once `finalize_clip` has run (it resolves the pending itself
            // on every internal path); the single-exit cleanup below forfeits
            // the pending for any exit taken BEFORE it.
            let mut pending_resolved = false;
            // D8: set once the sidecar accepted a prompt; a relight job then always ends with `/interrupt`.
            let mut submitted_prompt = false;
            // Content checks: the checker (a no-op that only mints tokens when `off`), and what this job puts on
            // the renderer's disk — deleted at job end on every exit (D9, question 3).
            let checks = server.content_checks();
            let checks_on = checks.mode() != crate::ltx::checks::config::Mode::Off;
            let mut job_files = JobFiles::default();
            let mut listed_prompt: Option<String> = None;
            let mut outputs_listed = false;

            // The core runs as an inner future so that EVERY exit (there are
            // ~10 early returns) funnels through the ONE cleanup below —
            // without it, any error path taken after a disconnect deferred
            // completion would leave the session unsettled until job timeout.
            let core = async {
                // Inert in any release binary: `debug_assertions` is off under
                // `--release`, so the shipped artefact cannot panic here even
                // if a future construction site sets the field.
                if cfg!(debug_assertions) {
                    match panic_seam {
                        Some(LtxPanicSeam::BeforeResolve) => {
                            panic!("LTX test seam: panic before resolve")
                        }
                        Some(LtxPanicSeam::AfterResolve) => {
                            pending_resolved = true;
                            panic!("LTX test seam: panic after resolve")
                        }
                        None => {}
                    }
                }
                // D20: the session must have been opened for THIS template's
                // model — settlement pays at the session's model price — and be
                // one this node's proof can land on (Active, this host's, its
                // deposit covering the job), or the clip delivers free. Checked
                // before any input is staged or GPU work starts; skipped where the
                // server has no checkpoint manager (tests, plaintext mode), as
                // checkpoint submission is.
                if let Some(cm) = server.get_checkpoint_manager().await {
                    let tracked = match job_id {
                        Some(jid) => server
                            .ltx_tracker()
                            .get_job_info(jid)
                            .await
                            .map_or(0, |info| info.total_tokens),
                        None => 0,
                    };
                    let tokens = submit::ltx_tokens(job.frames, job.resolution.w, job.resolution.h);
                    // VFX Passes D6: the expected session model follows the template's family.
                    let store = server.get_ltx_template_store().await;
                    let expected = crate::ltx::template::expected_session_model(
                        store.as_ref().and_then(|s| s.entry(&job.template_id)),
                        &job.template_id,
                    );
                    if let Err(e) = crate::ltx::template::session_gate_for_model(
                        job_id,
                        expected,
                        &job.template_id,
                        tokens,
                        tracked,
                        &cm.get_host_address(),
                        |jid| cm.query_session_model(jid),
                        |jid| cm.query_session_jobs_raw(jid),
                        crate::ltx::template::GateTiming::PRODUCTION,
                    )
                    .await
                    {
                        send_err(&progress_tx, "VALIDATION_FAILED", &e, key, sid, rid).await;
                        return;
                    }
                }
                // Content checks (D7): the prompt, first step after the session gate — before admission, staging
                // or GPU time. The send doubles as a disconnect gate. Nothing here runs when checks are `off`.
                let mut cjob = checks.job(sid, job_id, client_address.as_deref());
                if checks_on {
                    if !send_stage(&progress_tx, "checking", 0, key, sid, rid).await {
                        warn!("LTX job abandoned before its checks: client disconnected");
                        return;
                    }
                    let fixed_prompt = match server.get_ltx_template_store().await {
                        Some(store) => store
                            .entry(&job.template_id)
                            .and_then(|e| e.fixed_prompt.as_ref())
                            .is_some(),
                        None => false,
                    };
                    if let Err(refusal) = checks
                        .check_prompt(&mut cjob, &job.prompt, fixed_prompt)
                        .await
                    {
                        send_err(&progress_tx, refusal.code, &refusal.message, key, sid, rid).await;
                        return;
                    }
                }
                // VFX Passes D8: GPU admission, after D20 and before any input is
                // staged. A relight job needs the pins to match, the sidecar idle
                // and enough free VRAM; an LTX job first empties the relight
                // sidecar when one is configured.
                let relight_pins = server.relight_pins().await;
                let mut relight_echo: Option<crate::ltx::relight::RelightEcho> = None;
                if is_relight {
                    let comfy = server.get_ltx_client().await;
                    match crate::ltx::relight::admit_relight(
                        &client,
                        comfy.as_deref(),
                        &admit_cfg,
                        relight_pins.as_ref(),
                    )
                    .await
                    {
                        Ok(echo) => relight_echo = Some(echo),
                        Err((code, msg)) => {
                            send_err(&progress_tx, code, &msg, key, sid, rid).await;
                            return;
                        }
                    }
                } else if let Some(rc) = server.get_relight_client().await {
                    if let Err((code, msg)) =
                        crate::ltx::relight::free_relight_before_ltx(&rc, &admit_cfg).await
                    {
                        send_err(&progress_tx, code, &msg, key, sid, rid).await;
                        return;
                    }
                }
                // 8.60.6: ComfyUI (`--highvram`) keeps the last job's models resident. A job of ANOTHER template finds them
                // in the way (2026-10-18: a 4K Refine after Slow Motion ran out of GPU memory at load), so the LTX sidecar
                // is emptied first when the template changes; same-template jobs (Batch parts) keep their warm models.
                if !is_relight {
                    free_ltx_on_template_change(&client, &job.template_id).await;
                }
                // D3: whether this job's control clip must carry every billed
                // frame, from the template's advertised `exactControl`. No store
                // (`ApiServer::new_for_test()`) → false: never a refusal.
                let (exact, prompt_required) = match server.get_ltx_template_store().await {
                    Some(store) => {
                        let e = store.entry(&job.template_id);
                        (
                            e.is_some_and(|e| {
                                exact_applies(e.exact_control == Some(true), job.frames)
                            }),
                            // K4: a fixed-prompt template's prompt is stored pre-encoded (no `Prompt` handle needed).
                            e.and_then(|e| e.fixed_prompt.as_ref()).is_none(),
                        )
                    }
                    None => (false, true),
                };
                // Conditioned templates: fetch each input image/video from S5,
                // upload to ComfyUI, patch the LoadImage/LoadVideo nodes, and
                // collect the per-input `keccak256(plaintext)` for the v2/v3
                // commitment. Both empty for t2v.
                let mut image_hashes: Vec<[u8; 32]> = Vec::new();
                let mut video_hashes: Vec<[u8; 32]> = Vec::new();
                let patched_graph = match prepare_inputs(
                    &client,
                    &job,
                    patched_graph,
                    &mut image_hashes,
                    &mut video_hashes,
                    deep_total_cap,
                    exact,
                    prompt_required,
                    &mut CheckCtx {
                        checks: &checks,
                        job: &mut cjob,
                        files: &mut job_files,
                        relight: is_relight,
                    },
                )
                .await
                {
                    Ok(g) => g,
                    Err(e) => {
                        send_err(&progress_tx, e.code, &e.message, key, sid, rid).await;
                        return;
                    }
                };

                // D8 (c) once more: staging the inputs took time.
                if is_relight {
                    if let Err((code, msg)) =
                        crate::ltx::relight::repoll_vram(&client, &admit_cfg).await
                    {
                        send_err(&progress_tx, code, &msg, key, sid, rid).await;
                        return;
                    }
                }
                // 1. Submit graph → prompt_id.
                let prompt_id = match client.submit(&patched_graph).await {
                    Ok(p) => {
                        submitted_prompt = true;
                        listed_prompt = Some(p.clone());
                        p
                    }
                    Err(e) => {
                        send_err(
                            &progress_tx,
                            "GENERATION_FAILED",
                            &format!("submit failed: {e}"),
                            key,
                            sid,
                            rid,
                        )
                        .await;
                        return;
                    }
                };

                // 2. Watch + stream generating progress. A failed send_stage means
                // the OUTER progress channel is gone (WS disconnect) — but watch_rx
                // would stay alive, so `watch` would block until job timeout (the
                // 64-slot channel fills) or complete and bill an undeliverable
                // clip. Make abandonment DETERMINISTIC instead: drop the receiver
                // (watch's sender then errors → watch returns promptly), interrupt
                // ComfyUI (stop wasting GPU), and take a "client disconnected"
                // error exit BEFORE any billing/submit — the single-exit cleanup
                // turns that into forfeit → deferred completion at 0 tokens (user
                // refunded, host eats the GPU time; deliver-after-disconnect is a
                // future milestone).
                let (watch_tx, mut watch_rx) = mpsc::channel::<Progress>(64);
                let (wc, pid) = (client.clone(), prompt_id.clone());
                let watch_handle =
                    tokio::spawn(async move { wc.watch(&pid, watch_tx, timeout_secs).await });
                let mut client_gone = false;
                while let Some(p) = watch_rx.recv().await {
                    if let Progress::Progress { value, max } = p {
                        let pct = if max > 0 {
                            ((value as u64 * 100) / max as u64) as u32
                        } else {
                            0
                        };
                        if !send_stage(&progress_tx, "generating", pct, key, sid, rid).await {
                            client_gone = true;
                            break;
                        }
                    }
                }
                if client_gone {
                    drop(watch_rx);
                    let _ = client.interrupt().await;
                    let _ = watch_handle.await;
                    warn!("LTX job abandoned mid-render: client disconnected (render interrupted)");
                    return;
                }
                match watch_handle.await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        // D8: the sidecar's GPU_BUSY is retryable (CAPACITY).
                        let code = crate::ltx::relight::watch_error_code(&e.to_string());
                        send_err(
                            &progress_tx,
                            code,
                            &format!("generation failed: {e}"),
                            key,
                            sid,
                            rid,
                        )
                        .await;
                        return;
                    }
                    Err(_) => {
                        send_err(
                            &progress_tx,
                            "GENERATION_FAILED",
                            "watch task panicked",
                            key,
                            sid,
                            rid,
                        )
                        .await;
                        return;
                    }
                }

                // D3: the whole-job deadline, first check (right after `watch`).
                if is_relight {
                    if let crate::ltx::relight::FinaliseDecision::Abandon(m) =
                        crate::ltx::relight::relight_finalise_decision(
                            work_elapsed(started.elapsed(), cjob.total),
                            std::time::Duration::from_secs(admit_cfg.deadline_secs),
                            Ok(()),
                        )
                    {
                        send_err(&progress_tx, "GENERATION_FAILED", &m, key, sid, rid).await;
                        return;
                    }
                }
                // 3. EXR pipeline. Enumerate THIS prompt's outputs (scoped by prompt_id) —
                // NOT a glob of the shared output dir, which would leak other concurrent
                // jobs' frames into this manifest/capability set.
                let output_refs = match client.outputs(&prompt_id).await {
                    Ok(r) => {
                        outputs_listed = true;
                        for o in &r {
                            checks.note_output(
                                &mut job_files,
                                is_relight,
                                &o.subfolder,
                                &o.filename,
                            );
                        }
                        r
                    }
                    Err(e) => {
                        send_err(
                            &progress_tx,
                            "GENERATION_FAILED",
                            &format!("output enumeration failed: {e}"),
                            key,
                            sid,
                            rid,
                        )
                        .await;
                        return;
                    }
                };
                // `outputs()` already returned only the deliverables, sorted (NM1 D22's ONE
                // filter, shared with the live test): no "temp" preview or uploaded "input"
                // clip can pollute the manifest or trip the count check.
                // A2 (EXR masters): for `exr-frames` jobs, enforce the delivery
                // convention — frames[0] = the preview mp4, frames[1..] = the EXR
                // sequence in filename order, EXR count == billed frames (fail
                // closed). Legacy jobs pass through byte-identically.
                let output_refs = match exr::order_refs(&job, output_refs) {
                    Ok(r) => r,
                    Err(e) => {
                        send_err(
                            &progress_tx,
                            "GENERATION_FAILED",
                            &format!("delivery ordering failed: {e}"),
                            key,
                            sid,
                            rid,
                        )
                        .await;
                        return;
                    }
                };
                if output_refs.is_empty() {
                    send_err(
                        &progress_tx,
                        "GENERATION_FAILED",
                        "no frames produced",
                        key,
                        sid,
                        rid,
                    )
                    .await;
                    return;
                }
                // The output count is advisory this pass: the pinned graph controls clip
                // length (a single video file, or an EXR sequence), so `job.frames` need not
                // equal the delivered count. Billing still uses `job.frames`; just surface any
                // divergence in the logs rather than failing a legitimate video artefact.
                if job.output != OutputKind::ExrFrames && output_refs.len() != job.frames as usize {
                    warn!(
                        "LTX output count {} differs from requested frames {} (advisory this pass)",
                        output_refs.len(),
                        job.frames
                    );
                }
                let cm = match server.get_checkpoint_manager().await {
                    Some(cm) => cm,
                    None => {
                        send_err(
                            &progress_tx,
                            "GENERATION_FAILED",
                            "storage unavailable",
                            key,
                            sid,
                            rid,
                        )
                        .await;
                        return;
                    }
                };
                let s5 = cm.get_s5_storage();
                // Fold the always-present, always-unique prompt_id into the S5 path so
                // concurrent jobs (or job_id-less requests) can never collide on the same
                // `home/ltx/...` prefix; job_id stays in front for operator correlation.
                let job_tag = format!(
                    "{}-{}",
                    job_id
                        .map(|j| j.to_string())
                        .unwrap_or_else(|| "unknown".to_string()),
                    prompt_id
                );
                // retention never touches a job that is being worked on (held until this task ends)
                let _in_flight = crate::ltx::retention::hold(&job_tag);

                // Stage-transition sends double as DISCONNECT GATES: a failed
                // send means the client is gone, and every capability CID
                // delivered only in `ltx_complete` would die unsent — billing
                // an undeliverable clip. Abandon at each cheap gate BEFORE the
                // next irreversible step (S5 uploads / the proof submit); the
                // single-exit cleanup forfeits and settles at 0 for this clip.
                // (The per-frame pct sends stay fire-and-forget; the next gate
                // catches a mid-loop disconnect before the submit.) Residual
                // accepted window: a disconnect after the finalising gate, i.e.
                // during upload+submit itself.
                if !send_stage(&progress_tx, "encrypting", 0, key, sid, rid).await {
                    warn!("LTX job abandoned post-render: client disconnected before delivery");
                    return;
                }
                // AP2 (D2): every output is marked between the fetch and the upload, so outputCID, the Merkle
                // root and proofHash bind the MARKED bytes; any marking failure ends the job before an upload.
                let Some(grant) = provenance else {
                    send_err(
                        &progress_tx,
                        "PROVENANCE_FAILED",
                        "no provenance reservation",
                        key,
                        sid,
                        rid,
                    )
                    .await;
                    return;
                };
                let signing_deadline = crate::ltx::provenance::finalise::signing_deadline(
                    grant.reservation.expires_at,
                    // the relight whole-job deadline, extended by the longest the checks can take
                    is_relight.then(|| {
                        started
                            + std::time::Duration::from_secs(
                                admit_cfg
                                    .deadline_secs
                                    .saturating_add(checks.max_check_secs()),
                            )
                    }),
                );
                let mut prov = crate::ltx::provenance::finalise::ProvenanceCtx {
                    reservation: grant.reservation,
                    ingredient_formats: grant.formats,
                    row: grant.row,
                    signer: grant.runtime.signer.as_ref(),
                    ffmpeg: &grant.runtime.ffmpeg,
                    reserve: grant.runtime.reserve,
                    deadline: signing_deadline,
                    time: crate::ltx::provenance::utc_now_rfc3339(),
                    resolver_url: crate::ltx::provenance::RESOLVER_URL.to_string(),
                    exr_hashes: vec![],
                    mp4_done: false,
                    sequence_signed: false,
                };
                let total = output_refs.len();
                let mut caps = Vec::with_capacity(total);
                let mut hashes = Vec::with_capacity(total);
                // Content checks (D5): set by the result check on the job's FIRST artefact; every output's marking
                // needs it, so nothing is marked, uploaded or billed for a job whose result was not checked.
                let mut result_checked: Option<crate::ltx::checks::ResultChecked> = None;
                // 8.65.4: the SHA-256 of the marked first artefact (the mp4 the client receives) and how it was
                // cleared; recorded as a cleared result only once the job completes.
                let mut pending_clear: Option<(String, crate::ltx::checks::cleared::Cleared)> =
                    None;
                for (i, r) in output_refs.iter().enumerate() {
                    let dest = format!("home/ltx/job_{job_tag}/frame_{i:05}.bin");
                    // Pull the rendered file over ComfyUI's /view (no shared volume), then
                    // encrypt+upload its bytes.
                    let bytes = match client.download(r).await {
                        Ok(b) => b,
                        Err(e) => {
                            send_err(
                                &progress_tx,
                                "GENERATION_FAILED",
                                &format!("fetch {} from comfyui failed: {e}", r.filename),
                                key,
                                sid,
                                rid,
                            )
                            .await;
                            return;
                        }
                    };
                    if result_checked.is_none() {
                        let outcome = match relight_route.as_ref() {
                            // 8.65.1 (D5): VFX Passes outputs are technical passes computed from the input clip,
                            // which this job has already had checked; their result is not judged. In `enforce`
                            // a job with no checked input gets no token (CHECK_UNAVAILABLE).
                            Some(route) => {
                                checks.result_of_technical_passes(&mut cjob, route).await
                            }
                            None => {
                                // 8.65.3 (D5): the same family for Cut-out: a listed template, an empty prompt and
                                // every input checked in this job. Otherwise the result is checked as always.
                                if let Some(token) =
                                    checks.result_of_fixed_graph_template(&cjob, &job)
                                {
                                    Ok(token)
                                } else {
                                    if checks_on
                                        && !send_stage(&progress_tx, "checking", 0, key, sid, rid)
                                            .await
                                    {
                                        warn!("LTX job abandoned before its result check: client disconnected");
                                        return;
                                    }
                                    checks.check_result(&mut cjob, &r.filename, &bytes).await
                                }
                            }
                        };
                        match outcome {
                            Ok(token) => result_checked = Some(token),
                            Err(refusal) => {
                                send_err(
                                    &progress_tx,
                                    refusal.code,
                                    &refusal.message,
                                    key,
                                    sid,
                                    rid,
                                )
                                .await;
                                return;
                            }
                        }
                    }
                    let Some(checked) = result_checked.as_ref() else {
                        send_err(
                            &progress_tx,
                            crate::ltx::checks::CHECK_UNAVAILABLE,
                            crate::ltx::checks::MSG_UNAVAILABLE,
                            key,
                            sid,
                            rid,
                        )
                        .await;
                        return;
                    };
                    let bytes = match crate::ltx::provenance::finalise::finalise_output(
                        &mut prov,
                        &r.filename,
                        bytes,
                        checked,
                    )
                    .await
                    {
                        Ok(b) => b,
                        Err(e) => {
                            send_err(
                                &progress_tx,
                                "PROVENANCE_FAILED",
                                &format!("marking {} failed: {e}", r.filename),
                                key,
                                sid,
                                rid,
                            )
                            .await;
                            return;
                        }
                    };
                    if i == 0 && r.filename.to_ascii_lowercase().ends_with(".mp4") {
                        if let Some(how) = checked.cleared_how() {
                            let sha = <sha2::Sha256 as sha2::Digest>::digest(&bytes);
                            pending_clear = Some((hex::encode(sha), how));
                        }
                    }
                    // D3: relight frames get RELIGHT_UPLOAD_ATTEMPTS tries in total.
                    let attempts = if is_relight {
                        submit::RELIGHT_UPLOAD_ATTEMPTS
                    } else {
                        1
                    };
                    match submit::upload_frame_with_retry(s5, &dest, bytes, attempts).await {
                        Ok((cap, h)) => {
                            caps.push(cap);
                            hashes.push(h);
                        }
                        Err(e) => {
                            send_err(
                                &progress_tx,
                                "GENERATION_FAILED",
                                &format!("frame upload failed: {e}"),
                                key,
                                sid,
                                rid,
                            )
                            .await;
                            return;
                        }
                    }
                    let pct = (((i + 1) * 100) / total) as u32;
                    let _ = send_stage(&progress_tx, "encrypting", pct, key, sid, rid).await;
                }

                // D9: the sequence manifest over the marked EXR frames, signed before the proof is built.
                if let Err(e) = crate::ltx::provenance::finalise::finalise_sequence(&mut prov).await
                {
                    send_err(
                        &progress_tx,
                        "PROVENANCE_FAILED",
                        &e.to_string(),
                        key,
                        sid,
                        rid,
                    )
                    .await;
                    return;
                }
                if let Err(e) = crate::ltx::provenance::finalise::check_complete(&prov) {
                    send_err(
                        &progress_tx,
                        "PROVENANCE_FAILED",
                        &e.to_string(),
                        key,
                        sid,
                        rid,
                    )
                    .await;
                    return;
                }
                if !send_stage(&progress_tx, "uploading", 0, key, sid, rid).await {
                    warn!("LTX job abandoned post-encrypt: client disconnected before delivery");
                    return;
                }
                let manifest = match exr::build_manifest(&hashes, &job) {
                    Ok(m) => m,
                    Err(e) => {
                        send_err(
                            &progress_tx,
                            "GENERATION_FAILED",
                            &format!("manifest build failed: {e}"),
                            key,
                            sid,
                            rid,
                        )
                        .await;
                        return;
                    }
                };
                let output_cid = match exr::upload_manifest(
                    &manifest,
                    s5,
                    &format!("home/ltx/job_{job_tag}/manifest.json"),
                )
                .await
                {
                    Ok(c) => c,
                    Err(e) => {
                        send_err(
                            &progress_tx,
                            "GENERATION_FAILED",
                            &format!("manifest upload failed: {e}"),
                            key,
                            sid,
                            rid,
                        )
                        .await;
                        return;
                    }
                };

                // The LAST gate before the proof submit — after this the clip
                // is billed, so an unsendable ltx_complete must be ruled out
                // as late as detection allows.
                if !send_stage(&progress_tx, "finalising", 0, key, sid, rid).await {
                    warn!("LTX job abandoned pre-submit: client disconnected before delivery");
                    return;
                }
                // `tokens` is the ONE variable feeding tokensClaimed, the wire
                // billing.tokens and the tracker (§B triple equality).
                let tokens = submit::ltx_tokens(job.frames, job.resolution.w, job.resolution.h);
                // VFX Passes D18 + D3: a relight job re-reads its session right
                // after the finalising gate (a client can reclaim the deposit
                // during a long silent render) and checks the whole-job deadline
                // again; `tokens_before` is this read's `tokens_used`.
                let mut tokens_before = U256::zero();
                if is_relight {
                    let tracked = match job_id {
                        Some(jid) => server
                            .ltx_tracker()
                            .get_job_info(jid)
                            .await
                            .map_or(0, |info| info.total_tokens),
                        None => 0,
                    };
                    let snap = match job_id {
                        Some(jid) => crate::ltx::template::read_with_retry(
                            3,
                            std::time::Duration::from_secs(2),
                            std::time::Duration::from_secs(10),
                            || cm.query_session_jobs_raw(jid),
                        )
                        .await
                        .and_then(|r| crate::training::accept::decode_session_snapshot(&r)),
                        None => Err("the job has no session id".to_string()),
                    };
                    let this_host = cm.get_host_address();
                    let terms = snap.as_ref().map_err(Clone::clone).and_then(|s| {
                        let host = this_host.parse::<ethers::types::Address>().map_err(|e| {
                            format!("this node's host address {this_host:?} is unreadable: {e}")
                        })?;
                        crate::ltx::template::check_session_terms(s, host, tokens, tracked)
                    });
                    match crate::ltx::relight::relight_finalise_decision(
                        work_elapsed(started.elapsed(), cjob.total),
                        std::time::Duration::from_secs(admit_cfg.deadline_secs),
                        terms,
                    ) {
                        crate::ltx::relight::FinaliseDecision::Abandon(m) => {
                            send_err(&progress_tx, "GENERATION_FAILED", &m, key, sid, rid).await;
                            return;
                        }
                        crate::ltx::relight::FinaliseDecision::Proceed => {
                            tokens_before = snap
                                .as_ref()
                                .map(|s| s.tokens_used)
                                .expect("Proceed implies Ok");
                        }
                    }
                }
                // Relight (D11): EnvMeta from the pins and the admission echo.
                // LTX — TODO(GPU-acceptance): real reproduction hashes hydrate envHash.
                let env_meta = match (relight_pins.as_ref(), relight_echo.as_ref()) {
                    (Some(pins), Some(echo)) if is_relight => {
                        crate::ltx::relight::relight_env_meta(
                            pins,
                            echo,
                            &env_or("LTX_NODE_COMMIT"),
                        )
                    }
                    _ => EnvMeta {
                        weights_hash: env_or("LTX_WEIGHTS_HASH"),
                        lora_hash: env_or("LTX_LORA_HASH"),
                        comfy_commit: env_or("LTX_COMFY_COMMIT"),
                        node_commit: env_or("LTX_NODE_COMMIT"),
                        cuda_version: env_or("LTX_CUDA_VERSION"),
                        gpu_class: env_or("LTX_GPU_CLASS"),
                    },
                };
                let env_hash = attestation::env_hash(&env_meta);
                // D7: relight templates attest their own model id; LTX keeps
                // LTX_MODEL_ID until OQ-V5 (TODO(GPU-acceptance): node signing key).
                let store_now = server.get_ltx_template_store().await;
                let relight_model = match store_now.as_ref().and_then(|s| s.entry(&job.template_id))
                {
                    Some(entry) => crate::ltx::relight::attestation_model_id(entry),
                    None => None,
                };
                let model_id = relight_model.unwrap_or_else(|| {
                    std::env::var("LTX_MODEL_ID").unwrap_or_else(|_| ZERO_BYTES32.to_string())
                });
                let host = cm.get_host_address();
                let timestamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let att = match attestation::assemble(
                    model_id,
                    job.template_hash.clone(),
                    env_hash,
                    &job,
                    &image_hashes,
                    &video_hashes,
                    output_cid.clone(),
                    manifest.clone(),
                    session_id.clone(),
                    host,
                    timestamp,
                    None,
                ) {
                    Ok(a) => a,
                    Err(e) => {
                        send_err(
                            &progress_tx,
                            "GENERATION_FAILED",
                            &format!("attestation failed: {e}"),
                            key,
                            sid,
                            rid,
                        )
                        .await;
                        return;
                    }
                };
                // M1 economics: upload the attestation (proofCID) and submit ONE
                // submitProofOfWork per clip through the ProofSubmit seam on cm
                // (strict success: tx confirmed with receipt status 1).
                // finalize_clip resolves the pending on every internal path; a
                // submit failure still returns the proof_cid (clip delivery ≥
                // revenue — the node forfeits that clip's revenue), except that a
                // relight clip whose session closed unpaid is withheld (D18).
                let finalize = submit::finalize_clip(
                    s5,
                    Some(&*cm),
                    server.ltx_tracker(),
                    job_id,
                    pending_marked,
                    &job_tag,
                    &att,
                    tokens,
                )
                .await
                .map_err(|e| e.to_string());
                pending_resolved = true;
                // D18: a relight proof that did not confirm may still mine — ask
                // the chain before withholding anything.
                let reread = match (&finalize, is_relight, job_id) {
                    (Ok((_, false)), true, Some(jid)) => Some(
                        crate::ltx::template::read_with_retry(
                            3,
                            std::time::Duration::from_secs(2),
                            std::time::Duration::from_secs(10),
                            || cm.query_session_jobs_raw(jid),
                        )
                        .await
                        .and_then(|r| crate::training::accept::decode_session_snapshot(&r)),
                    ),
                    _ => None,
                };
                let price =
                    std::env::var("LTX_PRICE_PER_TOKEN").unwrap_or_else(|_| "0".to_string());
                let inner = match completion_outcome(
                    sidecar.as_deref(),
                    finalize,
                    reread,
                    tokens_before,
                    tokens,
                    &output_cid,
                    &caps,
                    &manifest,
                    &price,
                    rid,
                ) {
                    CompletionOutcome::Complete(inner) => inner,
                    CompletionOutcome::Fail(code, msg) => {
                        send_err(&progress_tx, code, &msg, key, sid, rid).await;
                        return;
                    }
                };
                if let Some(jid) = job_id {
                    let ppt = U256::from_dec_str(&price).unwrap_or_default();
                    let cost = U256::from(tokens).checked_mul(ppt).unwrap_or(U256::MAX);
                    // Metrics/observability totals: includes clips whose submit
                    // was forfeited (delivered but unproven) — the on-chain
                    // claim is what finalize_clip actually submitted.
                    server
                        .ltx_tracker()
                        .track(jid, Some(session_id.clone()), tokens, cost)
                        .await;
                }
                // 8.65.4: the delivered result is now a cleared result: recorded BEFORE the client can receive it
                // and send it back as the next part's input.
                if let Some((sha, how)) = pending_clear.take() {
                    checks.record_cleared(&sha, Some(how)).await;
                }
                let _ = progress_tx
                    .send(build_encrypted_ltx_response(&inner, key, sid, None))
                    .await;
                info!(
                    "LTX job {job_tag} complete: {} frames, outputCID={output_cid}",
                    caps.len()
                );
            };
            // DL16(a): a panic anywhere in the core used to unwind straight out
            // of the spawned task, skipping the single-exit cleanup below — the
            // clip's pending proof was then never forfeited, `pending_count`
            // stayed at 1 forever, and the later disconnect path took
            // `defer_completion` (true) and returned WITHOUT completing the
            // session. Catching the unwind restores the single exit. (`panic =
            // unwind` is in force; no profile sets `panic = "abort"`.)
            let panicked = AssertUnwindSafe(core).catch_unwind().await.is_err();
            // VFX Passes D8: a relight job that reached the sidecar always ends
            // with `/interrupt` to the RELIGHT sidecar (a no-op when idle) BEFORE
            // the slot is released, so it can never hit the next job. Never to
            // ComfyUI, which may be an interactive install.
            if is_relight && submitted_prompt {
                let _ =
                    tokio::time::timeout(std::time::Duration::from_secs(10), client.interrupt())
                        .await;
            }
            // Content checks (D9, question 3): delete what this job left in the renderer's folders — on every
            // exit, a refusal included — while the slot is still held, so the next job can never be handed a
            // file this one is deleting. Every await here is bounded; nothing runs when the folders are not set.
            if checks.tracks_files(is_relight) {
                if let (Some(pid), false) = (listed_prompt.as_deref(), outputs_listed) {
                    // the job ended before it listed its outputs (a failed or interrupted render)
                    let listing = tokio::time::timeout(
                        std::time::Duration::from_secs(10),
                        client.outputs(pid),
                    )
                    .await;
                    if let Ok(Ok(refs)) = listing {
                        for o in &refs {
                            checks.note_output(
                                &mut job_files,
                                is_relight,
                                &o.subfolder,
                                &o.filename,
                            );
                        }
                    }
                }
                let ids = format!(
                    "session={} job={job_id:?}",
                    crate::ltx::checks::safe_id(sid)
                );
                checks
                    .delete_job_files(is_relight, std::mem::take(&mut job_files), &ids)
                    .await;
            }
            // Render is over on every core exit — release the VRAM slot before
            // any settlement sleeps (the deferred path can wait 35s+).
            drop(_permit);

            if panicked {
                error!(
                    "LTX job {:?} (session {sid}): generation task PANICKED — forfeiting the \
                     clip and running the single-exit cleanup",
                    job_id
                );
            }

            // ORDER MATTERS: the money cleanup runs BEFORE the terminal frame.
            // `send_err` awaits a send on a BOUNDED channel (capacity 32,
            // `api/server.rs:2916`) whose drain loop blocks inside
            // `ws_sender.send(...).await` with no write timeout — a client that
            // holds the socket open but stops reading TCP fills that channel and
            // parks the send forever. Sending first would therefore skip the
            // forfeit on exactly the input a hostile client controls.
            // SCOPE: ordering matters here for the PANIC exit. The wider
            // wedge — the core's other terminal exits parking inside the core
            // on a full channel — was OQ-L24, and is now closed separately by
            // bounding the WebSocket writes themselves (`send_ws_frame_bounded`),
            // so a non-reading client can no longer park any of them.
            // Nothing is lost by
            // going second: the deferred branch of the cleanup only runs when a
            // disconnect already happened (`completion_deferred`), in which case
            // this task's `progress_tx` belongs to a connection that is gone and
            // the frame is undeliverable anyway; when the client IS connected the
            // cleanup returns immediately after the forfeit.
            finish_ltx_task(&server, job_id, pending_marked, pending_resolved).await;

            if panicked {
                // Otherwise the client waits out LTX_JOB_TIMEOUT_SECS. Reuses
                // GENERATION_FAILED (DL9): the addon renders only the leading
                // ALLCAPS token, so a distinguishable code needs helper/addon
                // work (OQ-L8) and is outside Slice A.
                send_err(
                    &progress_tx,
                    "GENERATION_FAILED",
                    "generation failed unexpectedly",
                    key,
                    sid,
                    rid,
                )
                .await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_ltx_free_only_when_the_template_changes() {
        // 8.60.6 (mutation: always false -> the 4K-after-Slow-Motion OOM returns -> red; always true -> every Batch part
        // reloads its models -> red)
        use super::needs_ltx_free;
        assert!(needs_ltx_free(None, "ltx-refine-hdr"));
        assert!(needs_ltx_free(Some("ltx-slowmo-hdr"), "ltx-refine-hdr"));
        assert!(!needs_ltx_free(Some("ltx-refine-hdr"), "ltx-refine-hdr"));
    }

    use super::validate_duration;
    use crate::ltx::types::{LtxJob, OutputKind, Resolution};

    fn job(frames: u32, fps: u32) -> LtxJob {
        LtxJob {
            template_id: "ltx-t2v-hdr".to_string(),
            template_hash: "0x00".to_string(),
            prompt: "p".to_string(),
            seed: "1".to_string(),
            frames,
            fps,
            resolution: Resolution { w: 1280, h: 720 },
            lora: "ltx-iclora-hdr@v1".to_string(),
            output: OutputKind::ExrSequence,
            images: None,
            videos: None,
            strength: None,
            azimuth: None,
            elevation: None,
            distance: None,
            // v8.44.x added this field; this helper was not updated with it, so
            // `cargo test --lib` has not compiled since. Duration validation
            // does not read it, so None is the right value here.
            speed: None,
            input_wire: None,
        }
    }

    #[test]
    fn test_validate_duration_guards_zero() {
        // The one validate_duration case the handler pipeline can't reach
        // (validate_bounds rejects a 0 frame count first); the accept /
        // divisibility / range matrix is exercised end-to-end in
        // tests/ltx_api/test_ws.rs::test_duration_{accepts,rejects}_matrix.
        assert!(validate_duration(&job(121, 0)).is_err(), "fps 0 guarded");
        assert!(validate_duration(&job(0, 24)).is_err(), "frames 0 guarded");
    }
}
