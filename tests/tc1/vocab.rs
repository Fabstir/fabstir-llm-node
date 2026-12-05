// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1

//! The vocabulary-only copies of the model files (plan TC1, D16.1): each GGUF's
//! metadata with its tokeniser and chat template, no weights. Made by
//! `temp/tc1/make-vocab-gguf.py`. Tests on them need no GPU.

use std::path::PathBuf;
use std::sync::OnceLock;

use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::LlamaModel;

/// host2's Qwen4-35B-A3B.
pub const QWEN4: &str = "qwen4-35b-a3b.vocab.gguf";
/// The UK host's Qwen3.8 Flash Next.
pub const UK: &str = "qwen38-flash-next.vocab.gguf";
/// Qwen4's vocabulary with the chat template taken out: a failing fixture.
pub const QWEN4_NO_TEMPLATE: &str = "qwen4-no-template.vocab.gguf";
/// The small model used on the dev GPU (Qwen3-VL 2B).
pub const SMALL: &str = "qwen3vl-2b-test.vocab.gguf";
/// A small SentencePiece model (tiny-vicuna) that stores no chat template.
pub const TINY_VICUNA: &str = "tiny-vicuna-1b.vocab.gguf";

pub fn backend() -> &'static LlamaBackend {
    static BACKEND: OnceLock<LlamaBackend> = OnceLock::new();
    BACKEND.get_or_init(|| LlamaBackend::init().expect("llama backend"))
}

fn dir() -> PathBuf {
    std::env::var("TC1_VOCAB_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("models/tc1-vocab"))
}

/// Load one copy. These tests are gates: a missing copy is a failure, with the
/// way to make it.
pub fn load(name: &str) -> LlamaModel {
    let path = dir().join(name);
    assert!(
        path.exists(),
        "{path:?} is missing: make it with temp/tc1/make-vocab-gguf.py (tracker, 'Where things are'), or set TC1_VOCAB_DIR"
    );
    let params = LlamaModelParams::default().with_vocab_only(true);
    LlamaModel::load_from_file(backend(), &path, &params).expect("the vocabulary loads")
}
