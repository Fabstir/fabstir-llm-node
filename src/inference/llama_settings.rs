// Copyright (c) 2025 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! llama.cpp load and context settings read from the environment (UKH1 U2,
//! plan D2 to D5 and D7).
//!
//! Every setting defaults to the behaviour before 8.67.0 when its variable is
//! unset or empty: no tensor override, llama.cpp's own mmap default (the
//! setter is not called at all), llama.cpp's thread defaults, no rope scaling
//! change and no top_k sampler. Parsing is pure (`from_lookup`) so it is
//! tested without a GPU; `from_env` is the one reader the engine
//! constructions in `main.rs` and `api/websocket/inference.rs` share.

use anyhow::{anyhow, Result};
use llama_cpp_2::context::params::{LlamaContextParams, RopeScalingType};
use std::ffi::CString;

/// The settings, parsed. `Default` is today's behaviour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlamaTuning {
    /// `LLAMA_CPU_MOE_LAYERS`: routed-expert tensors of layers `0..n` go to
    /// the CPU buffer type. 0 = no override.
    pub cpu_moe_layers: u32,
    /// `LLAMA_USE_MMAP=false` only. `true` and unset both leave llama.cpp's
    /// default (AUTO) alone.
    pub disable_mmap: bool,
    /// `LLAMA_THREADS`.
    pub n_threads: Option<i32>,
    /// `LLAMA_THREADS_BATCH`.
    pub n_threads_batch: Option<i32>,
    /// `ROPE_SCALING=yarn`.
    pub rope_yarn: bool,
    /// `YARN_ORIG_CTX`.
    pub yarn_orig_ctx: Option<u32>,
    /// `LLAMA_TOP_K` (> 0). Requests' own top_k (hard-coded 40 by every
    /// builder) is never used.
    pub top_k: Option<i32>,
    /// `LLAMA_SESSION_CONTEXT_REUSE=true` (UKH1 U10, plan D22g): keep one
    /// chat session's llama context alive between turns. Unset, empty or
    /// `false` = off.
    pub session_context_reuse: bool,
    /// `LLAMA_SESSION_CONTEXT_IDLE_SECS` (> 0): a kept context unused for
    /// this long is dropped. Unset or empty means
    /// [`DEFAULT_SESSION_CONTEXT_IDLE_SECS`].
    pub session_context_idle_secs: u64,
    /// Native image input (NV1, plan D1 and D14). Off unless
    /// `LLAMA_MMPROJ_PATH` is set.
    pub vision: VisionSettings,
    /// `LLAMA_TOOL_CALLING=true` (TC1, plan D4): offer tool calling by the
    /// loaded model's own chat template, when that model passes the check at
    /// load. Unset, empty or `false` = off = the behaviour before 8.71.0.
    pub tool_calling: bool,
}

impl Default for LlamaTuning {
    fn default() -> Self {
        Self {
            cpu_moe_layers: 0,
            disable_mmap: false,
            n_threads: None,
            n_threads_batch: None,
            rope_yarn: false,
            yarn_orig_ctx: None,
            top_k: None,
            session_context_reuse: false,
            session_context_idle_secs: DEFAULT_SESSION_CONTEXT_IDLE_SECS,
            vision: VisionSettings::default(),
            tool_calling: false,
        }
    }
}

/// Idle time after which a kept session context is dropped when
/// `LLAMA_SESSION_CONTEXT_IDLE_SECS` is unset.
pub const DEFAULT_SESSION_CONTEXT_IDLE_SECS: u64 = 600;

fn non_empty(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn parse_positive<T: std::str::FromStr + PartialOrd + Default>(
    name: &str,
    v: Option<String>,
) -> Result<Option<T>> {
    match non_empty(v) {
        None => Ok(None),
        Some(s) => {
            let n: T = s
                .parse()
                .map_err(|_| anyhow!("{name} must be a whole number, got {s:?}"))?;
            if n <= T::default() {
                return Err(anyhow!("{name} must be greater than 0, got {s:?}"));
            }
            Ok(Some(n))
        }
    }
}

impl LlamaTuning {
    /// Parse from any lookup (tests pass a map; production passes the
    /// process environment). A value that cannot be parsed refuses the start
    /// rather than falling back silently.
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let cpu_moe_layers = match non_empty(get("LLAMA_CPU_MOE_LAYERS")) {
            None => 0,
            Some(s) => s.parse::<u32>().map_err(|_| {
                anyhow!("LLAMA_CPU_MOE_LAYERS must be a whole number of layers, got {s:?}")
            })?,
        };
        let disable_mmap = match non_empty(get("LLAMA_USE_MMAP")) {
            None => false,
            Some(s) if s.eq_ignore_ascii_case("false") => true,
            Some(s) if s.eq_ignore_ascii_case("true") => false,
            Some(s) => return Err(anyhow!("LLAMA_USE_MMAP must be true or false, got {s:?}")),
        };
        let rope_yarn = match non_empty(get("ROPE_SCALING")) {
            None => false,
            Some(s) if s.eq_ignore_ascii_case("yarn") => true,
            Some(s) if s.eq_ignore_ascii_case("none") => false,
            Some(s) => {
                return Err(anyhow!(
                    "ROPE_SCALING must be yarn or none (unset = off), got {s:?}"
                ))
            }
        };
        let session_context_reuse = match non_empty(get("LLAMA_SESSION_CONTEXT_REUSE")) {
            None => false,
            Some(s) if s.eq_ignore_ascii_case("true") => true,
            Some(s) if s.eq_ignore_ascii_case("false") => false,
            Some(s) => {
                return Err(anyhow!(
                    "LLAMA_SESSION_CONTEXT_REUSE must be true or false, got {s:?}"
                ))
            }
        };
        let tool_calling = match non_empty(get("LLAMA_TOOL_CALLING")) {
            None => false,
            Some(s) if s.eq_ignore_ascii_case("true") => true,
            Some(s) if s.eq_ignore_ascii_case("false") => false,
            Some(s) => {
                return Err(anyhow!(
                    "LLAMA_TOOL_CALLING must be true or false, got {s:?}"
                ))
            }
        };
        Ok(Self {
            tool_calling,
            cpu_moe_layers,
            disable_mmap,
            n_threads: parse_positive("LLAMA_THREADS", get("LLAMA_THREADS"))?,
            n_threads_batch: parse_positive("LLAMA_THREADS_BATCH", get("LLAMA_THREADS_BATCH"))?,
            rope_yarn,
            yarn_orig_ctx: parse_positive("YARN_ORIG_CTX", get("YARN_ORIG_CTX"))?,
            top_k: parse_positive("LLAMA_TOP_K", get("LLAMA_TOP_K"))?,
            session_context_reuse,
            session_context_idle_secs: parse_positive(
                "LLAMA_SESSION_CONTEXT_IDLE_SECS",
                get("LLAMA_SESSION_CONTEXT_IDLE_SECS"),
            )?
            .unwrap_or(DEFAULT_SESSION_CONTEXT_IDLE_SECS),
            vision: VisionSettings::from_lookup(&get)?,
        })
    }

    /// The process environment.
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    /// The value to pass to `LlamaModelParams::with_use_mmap`, or `None` when
    /// the setter must not be called (keeps llama.cpp's AUTO load mode).
    pub fn use_mmap_override(&self) -> Option<bool> {
        if self.disable_mmap {
            Some(false)
        } else {
            None
        }
    }

    /// The CPU buffer-type override pattern for `cpu_moe_layers`, as a C
    /// string the caller keeps alive until `load_from_file` returns.
    pub fn cpu_moe_override(&self) -> Option<CString> {
        cpu_moe_pattern(self.cpu_moe_layers)
            .map(|p| CString::new(p).expect("pattern has no NUL byte"))
    }

    /// Apply the context settings. Unset fields leave the params untouched.
    pub fn apply_to_context(&self, mut params: LlamaContextParams) -> LlamaContextParams {
        if let Some(n) = self.n_threads {
            params = params.with_n_threads(n);
        }
        if let Some(n) = self.n_threads_batch {
            params = params.with_n_threads_batch(n);
        }
        if self.rope_yarn {
            params = params.with_rope_scaling_type(RopeScalingType::Yarn);
        }
        if let Some(n) = self.yarn_orig_ctx {
            params = params.with_yarn_orig_ctx(n);
        }
        params
    }

    /// One line for the start log.
    pub fn describe(&self) -> String {
        format!(
            "cpu_moe_layers={} pattern={} use_mmap={} threads={} threads_batch={} rope_scaling={} yarn_orig_ctx={} top_k={} session_context_reuse={} session_context_idle_secs={} {}",
            self.cpu_moe_layers,
            cpu_moe_pattern(self.cpu_moe_layers).unwrap_or_else(|| "none".into()),
            if self.disable_mmap { "false" } else { "default" },
            self.n_threads.map_or("default".into(), |n| n.to_string()),
            self.n_threads_batch.map_or("default".into(), |n| n.to_string()),
            if self.rope_yarn { "yarn" } else { "default" },
            self.yarn_orig_ctx.map_or("default".into(), |n| n.to_string()),
            self.top_k.map_or("none".into(), |n| n.to_string()),
            self.session_context_reuse,
            self.session_context_idle_secs,
            self.vision.describe(),
        )
    }
}

/// `blk\.(0|1|...|n-1)\.ffn_(up|down|gate)_(ch|)exps`, the routed-expert
/// tensors of the first `n` layers (llama.cpp's `--n-cpu-moe`). The `\.`
/// after the layer number keeps `blk.1` from matching `blk.10` to `blk.19`
/// under llama.cpp's unanchored `std::regex_search`. `None` for 0.
pub fn cpu_moe_pattern(n: u32) -> Option<String> {
    if n == 0 {
        return None;
    }
    let layers: Vec<String> = (0..n).map(|i| i.to_string()).collect();
    Some(format!(
        r"blk\.({})\.ffn_(up|down|gate)_(ch|)exps",
        layers.join("|")
    ))
}

impl LlamaTuning {
    /// The top_k sampler `LLAMA_TOP_K` asks for, or `None` (today: no top_k
    /// sampler). The chain places it before top_p (llama.cpp's order).
    pub fn top_k_sampler(&self) -> Option<llama_cpp_2::sampling::LlamaSampler> {
        self.top_k.map(llama_cpp_2::sampling::LlamaSampler::top_k)
    }

    /// Model params for the load: `base` (with `with_n_gpu_layers` etc.
    /// already applied), then the mmap setting, then pinned, then the CPU
    /// expert override. `cpu_override` is the string from
    /// [`cpu_moe_override`](Self::cpu_moe_override): the params keep a raw
    /// pointer into it, so the CALLER must keep it alive until
    /// `LlamaModel::load_from_file` has returned and the params are dropped.
    pub fn model_params(
        &self,
        base: llama_cpp_2::model::params::LlamaModelParams,
        cpu_override: Option<&std::ffi::CStr>,
    ) -> std::pin::Pin<Box<llama_cpp_2::model::params::LlamaModelParams>> {
        let base = match self.use_mmap_override() {
            Some(v) => base.with_use_mmap(v),
            None => base,
        };
        let mut pinned = Box::pin(base);
        if let Some(p) = cpu_override {
            pinned.as_mut().add_cpu_buft_override(p);
        }
        pinned
    }
}

/// `LLAMA_IMAGE_MAX_TOKENS` when unset (plan D14, J3).
pub const DEFAULT_IMAGE_MAX_TOKENS: u32 = 2048;
/// Upper bound of `LLAMA_IMAGE_MIN_TOKENS`'s default (`min(1024, max)`).
pub const DEFAULT_IMAGE_MIN_TOKENS_CAP: u32 = 1024;
/// llama.cpp's own bounds for Qwen-VL projectors (`clip.cpp`).
pub const IMAGE_TOKENS_RANGE: std::ops::RangeInclusive<u32> = 8..=4096;
/// Pixels one image token covers (patch 16, merge 2: 32 x 32).
pub const PIXELS_PER_IMAGE_TOKEN: u64 = 1024;
/// `LLAMA_IMAGE_SESSION_MAX_BYTES` when unset: 128 MiB (J4).
pub const DEFAULT_IMAGE_SESSION_MAX_BYTES: usize = 128 * 1024 * 1024;
/// `LLAMA_IMAGE_HOST_MAX_BYTES` when unset: 1 GiB (J4).
pub const DEFAULT_IMAGE_HOST_MAX_BYTES: usize = 1024 * 1024 * 1024;
/// `LLAMA_IMAGE_MESSAGE_MAX_BYTES` when unset: 40 MB decimal (D16, J9).
pub const DEFAULT_IMAGE_MESSAGE_MAX_BYTES: usize = 40_000_000;

/// Native image input settings (NV1, plan D1, D7, D14, D16). `Default` is
/// the feature off with the documented defaults: nothing about images
/// changes on a host that does not set `LLAMA_MMPROJ_PATH`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisionSettings {
    /// `LLAMA_MMPROJ_PATH`. `None` = feature off (the node before NV1).
    pub mmproj_path: Option<std::path::PathBuf>,
    /// `LLAMA_MMPROJ_SHA256` (64 hex, any case). Required when the path is set.
    pub mmproj_sha256: Option<[u8; 32]>,
    /// `LLAMA_MMPROJ_GPU` (true or false, default true).
    pub gpu: bool,
    /// `LLAMA_IMAGE_MAX_TOKENS` (8 to 4,096, default 2,048).
    pub image_max_tokens: u32,
    /// `LLAMA_IMAGE_MIN_TOKENS` (8 to 4,096). Unset = `min(1024, max)`; a set
    /// value above the maximum refuses the start.
    pub image_min_tokens: u32,
    /// `LLAMA_IMAGE_SESSION_MAX_BYTES` (> 0, default 128 MiB).
    pub session_max_bytes: usize,
    /// `LLAMA_IMAGE_HOST_MAX_BYTES` (> 0, default 1 GiB, at least the session cap).
    pub host_max_bytes: usize,
    /// `LLAMA_IMAGE_MESSAGE_MAX_BYTES` (> 0, default 40,000,000).
    pub message_max_bytes: usize,
}

impl Default for VisionSettings {
    fn default() -> Self {
        Self {
            mmproj_path: None,
            mmproj_sha256: None,
            gpu: true,
            image_max_tokens: DEFAULT_IMAGE_MAX_TOKENS,
            image_min_tokens: DEFAULT_IMAGE_MIN_TOKENS_CAP.min(DEFAULT_IMAGE_MAX_TOKENS),
            session_max_bytes: DEFAULT_IMAGE_SESSION_MAX_BYTES,
            host_max_bytes: DEFAULT_IMAGE_HOST_MAX_BYTES,
            message_max_bytes: DEFAULT_IMAGE_MESSAGE_MAX_BYTES,
        }
    }
}

fn parse_sha256_hex(name: &str, s: &str) -> Result<[u8; 32]> {
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(anyhow!(
            "{name} must be 64 hexadecimal characters (a SHA-256), got {} characters",
            s.len()
        ));
    }
    let mut out = [0u8; 32];
    hex::decode_to_slice(s.to_ascii_lowercase(), &mut out)
        .map_err(|e| anyhow!("{name} is not valid hex: {e}"))?;
    Ok(out)
}

fn parse_token_bound(name: &str, v: Option<String>) -> Result<Option<u32>> {
    match non_empty(v) {
        None => Ok(None),
        Some(s) => {
            let n: u32 = s
                .parse()
                .map_err(|_| anyhow!("{name} must be a whole number, got {s:?}"))?;
            if !IMAGE_TOKENS_RANGE.contains(&n) {
                return Err(anyhow!(
                    "{name} must be between {} and {}, got {n}",
                    IMAGE_TOKENS_RANGE.start(),
                    IMAGE_TOKENS_RANGE.end()
                ));
            }
            Ok(Some(n))
        }
    }
}

impl VisionSettings {
    /// Parse from the same lookup as [`LlamaTuning::from_lookup`]. A
    /// malformed value refuses the start, whether or not the feature is on.
    pub fn from_lookup(get: &impl Fn(&str) -> Option<String>) -> Result<Self> {
        let mmproj_path = non_empty(get("LLAMA_MMPROJ_PATH")).map(std::path::PathBuf::from);
        let mmproj_sha256 = match non_empty(get("LLAMA_MMPROJ_SHA256")) {
            None => None,
            Some(s) => Some(parse_sha256_hex("LLAMA_MMPROJ_SHA256", &s)?),
        };
        if mmproj_path.is_some() && mmproj_sha256.is_none() {
            return Err(anyhow!(
                "LLAMA_MMPROJ_SHA256 is required when LLAMA_MMPROJ_PATH is set"
            ));
        }
        let gpu = match non_empty(get("LLAMA_MMPROJ_GPU")) {
            None => true,
            Some(s) if s.eq_ignore_ascii_case("true") => true,
            Some(s) if s.eq_ignore_ascii_case("false") => false,
            Some(s) => return Err(anyhow!("LLAMA_MMPROJ_GPU must be true or false, got {s:?}")),
        };
        let image_max_tokens =
            parse_token_bound("LLAMA_IMAGE_MAX_TOKENS", get("LLAMA_IMAGE_MAX_TOKENS"))?
                .unwrap_or(DEFAULT_IMAGE_MAX_TOKENS);
        let image_min_tokens =
            match parse_token_bound("LLAMA_IMAGE_MIN_TOKENS", get("LLAMA_IMAGE_MIN_TOKENS"))? {
                None => DEFAULT_IMAGE_MIN_TOKENS_CAP.min(image_max_tokens),
                Some(n) if n > image_max_tokens => {
                    return Err(anyhow!(
                        "LLAMA_IMAGE_MIN_TOKENS ({n}) must not exceed LLAMA_IMAGE_MAX_TOKENS ({image_max_tokens})"
                    ))
                }
                Some(n) => n,
            };
        let session_max_bytes: usize = parse_positive(
            "LLAMA_IMAGE_SESSION_MAX_BYTES",
            get("LLAMA_IMAGE_SESSION_MAX_BYTES"),
        )?
        .unwrap_or(DEFAULT_IMAGE_SESSION_MAX_BYTES);
        let host_max_bytes: usize = parse_positive(
            "LLAMA_IMAGE_HOST_MAX_BYTES",
            get("LLAMA_IMAGE_HOST_MAX_BYTES"),
        )?
        .unwrap_or(DEFAULT_IMAGE_HOST_MAX_BYTES);
        if host_max_bytes < session_max_bytes {
            return Err(anyhow!(
                "LLAMA_IMAGE_HOST_MAX_BYTES ({host_max_bytes}) must be at least LLAMA_IMAGE_SESSION_MAX_BYTES ({session_max_bytes})"
            ));
        }
        let message_max_bytes: usize = parse_positive(
            "LLAMA_IMAGE_MESSAGE_MAX_BYTES",
            get("LLAMA_IMAGE_MESSAGE_MAX_BYTES"),
        )?
        .unwrap_or(DEFAULT_IMAGE_MESSAGE_MAX_BYTES);
        Ok(Self {
            mmproj_path,
            mmproj_sha256,
            gpu,
            image_max_tokens,
            image_min_tokens,
            session_max_bytes,
            host_max_bytes,
            message_max_bytes,
        })
    }

    /// A projector is configured: the native image path is on.
    pub fn enabled(&self) -> bool {
        self.mmproj_path.is_some()
    }

    /// The most pixels an image is given to the model with
    /// (`image_max_tokens` x 1,024, plan D3).
    pub fn max_pixels(&self) -> u64 {
        u64::from(self.image_max_tokens) * PIXELS_PER_IMAGE_TOKEN
    }

    /// The start log's part. Never prints the hash (not secret, but noise).
    pub fn describe(&self) -> String {
        match &self.mmproj_path {
            None => "native_vision=off".to_string(),
            Some(p) => format!(
                "native_vision=on mmproj={} mmproj_gpu={} image_tokens={}..{} image_session_max_bytes={} image_host_max_bytes={} image_message_max_bytes={}",
                p.display(),
                self.gpu,
                self.image_min_tokens,
                self.image_max_tokens,
                self.session_max_bytes,
                self.host_max_bytes,
                self.message_max_bytes,
            ),
        }
    }
}

/// Hash the projector file (streamed, 1 MiB at a time) and compare it with
/// `expected`. The error names the path and both hashes. Never panics.
pub fn verify_mmproj_sha256(path: &std::path::Path, expected: &[u8; 32]) -> Result<()> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = std::fs::File::open(path)
        .map_err(|e| anyhow!("cannot open projector {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| anyhow!("cannot read projector {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let actual: [u8; 32] = hasher.finalize().into();
    if &actual != expected {
        return Err(anyhow!(
            "projector {} has SHA-256 {} but LLAMA_MMPROJ_SHA256 is {}; refusing to start",
            path.display(),
            hex::encode(actual),
            hex::encode(expected)
        ));
    }
    Ok(())
}
