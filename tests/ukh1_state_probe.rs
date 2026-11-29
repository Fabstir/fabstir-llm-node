// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! UKH1 U10 ground-truth probe: can a kept llama context of the
//! hybrid recurrent model be continued, and rolled back to a turn boundary
//! with a recurrent-state snapshot? Raw llama-cpp-2, no engine. #[ignore].
//!
//!   UKH1_GATE_MODEL=... UKH1_GATE_CTX=131072 UKH1_PROBE_TOKENS=40000 \
//!   cargo test -j 4 --test ukh1_state_probe -- --ignored --nocapture --test-threads=1

use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::context::session::LlamaStateSeqFlags;
use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::sampling::LlamaSampler;
use llama_cpp_2::token::LlamaToken;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::time::Instant;

const N_BATCH: usize = 2048;

fn long_question(tokens: usize) -> String {
    let lines = tokens / 33;
    let needle_at = lines / 10;
    let mut s =
        String::from("Below is a receiver log. Read it, then answer the question at the end.\n\n");
    for i in 0..lines {
        if i == needle_at {
            s.push_str("Note: the maintenance code for station ZULU-7 is 48213.\n");
        }
        s.push_str(&format!(
            "Record {:06}: station KILO-{} logged clock offset {}.{:03} ns, C/N0 {}.{} dB-Hz, {} satellites tracked.\n",
            i, i % 97, (i * 7) % 50, (i * 13) % 1000, 35 + (i % 15), i % 10, 6 + (i % 9)
        ));
    }
    s.push_str("\nQuestion: what is the maintenance code for station ZULU-7? Answer with the number, then one sentence on where you found it.");
    s
}

fn tok(model: &LlamaModel, text: &str, bos: bool) -> Vec<LlamaToken> {
    model.vocab().tokenize(text.as_bytes(), bos, true)
}

/// Decode `tokens` at positions `start..`, logits on the last one.
fn decode_from(
    ctx: &mut LlamaContext,
    batch: &mut LlamaBatch,
    tokens: &[LlamaToken],
    start: usize,
) {
    let total = tokens.len();
    let mut done = 0;
    while done < total {
        batch.clear();
        let end = (done + N_BATCH).min(total);
        for i in done..end {
            batch
                .add(tokens[i], (start + i) as i32, &[0], i == total - 1)
                .unwrap();
        }
        ctx.decode(batch).expect("decode");
        done = end;
    }
}

/// Greedy-generate `n` tokens from position `pos`; returns the ids.
fn greedy(
    ctx: &mut LlamaContext,
    batch: &mut LlamaBatch,
    model: &LlamaModel,
    pos: usize,
    n: usize,
) -> Vec<LlamaToken> {
    let mut sampler = LlamaSampler::chain_simple(vec![LlamaSampler::greedy()]);
    let eos = model.vocab().eos();
    let mut out = Vec::new();
    for k in 0..n {
        let t = sampler.sample(ctx, -1);
        if t == eos {
            break;
        }
        out.push(t);
        batch.clear();
        batch.add(t, (pos + k) as i32, &[0], true).unwrap();
        ctx.decode(batch).expect("decode gen");
    }
    out
}

fn text(model: &LlamaModel, toks: &[LlamaToken]) -> String {
    let mut b = Vec::new();
    for t in toks {
        b.extend(model.vocab().token_to_piece(*t, true, None));
    }
    String::from_utf8_lossy(&b).into_owned()
}

fn new_ctx<'a>(model: &'a LlamaModel, backend: &LlamaBackend, n_ctx: u32) -> LlamaContext<'a> {
    let p = LlamaContextParams::default()
        .with_n_ctx(NonZeroU32::new(n_ctx))
        .with_n_batch(N_BATCH as u32);
    model.new_context(backend, p).expect("context")
}

#[test]
#[ignore = "needs the GPU and UKH1_GATE_MODEL"]
fn state_probe() {
    let path = PathBuf::from(std::env::var("UKH1_GATE_MODEL").expect("UKH1_GATE_MODEL"));
    let n_ctx: u32 = std::env::var("UKH1_GATE_CTX")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(131072);
    let n_tok: usize = std::env::var("UKH1_PROBE_TOKENS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(40000);
    let gen_n = 120;

    let backend = LlamaBackend::init().unwrap();
    let t = Instant::now();
    let mp = LlamaModelParams::default()
        .with_n_gpu_layers(99)
        .with_use_mmap(false);
    let model = LlamaModel::load_from_file(&backend, &path, &mp).expect("load");
    println!("PROBE load_s={:.1}", t.elapsed().as_secs_f64());

    // Turn 1 prompt, as the node's ChatML builder renders it (thinking off prefill).
    let sys = "You are a careful assistant.";
    let q1 = long_question(n_tok * 100 / 147);
    let p1 = format!(
        "<|im_start|>system\n{sys}<|im_end|>\n<|im_start|>user\n{q1}<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n"
    );
    let t1 = tok(&model, &p1, true);
    let im_start = tok(&model, "<|im_start|>", false);
    assert_eq!(im_start.len(), 1, "im_start is one token");
    let boundary = t1.iter().rposition(|x| *x == im_start[0]).unwrap();
    println!(
        "PROBE turn1 tokens={} boundary={} tail={:?}",
        t1.len(),
        boundary,
        text(&model, &t1[boundary..])
    );

    let mut ctx = new_ctx(&model, &backend, n_ctx);
    let mut batch = LlamaBatch::new(N_BATCH, 1);

    // (1) prefill to the boundary, snapshot the recurrent state there.
    let t = Instant::now();
    decode_from(&mut ctx, &mut batch, &t1[..boundary], 0);
    let prefill_s = t.elapsed().as_secs_f64();
    println!(
        "PROBE prefill_to_boundary tokens={} s={:.2} tok_s={:.0}",
        boundary,
        prefill_s,
        boundary as f64 / prefill_s
    );

    let partial = LlamaStateSeqFlags::PARTIAL_ONLY;
    let size_partial = ctx.state_seq_get_size_ext(0, partial);
    let size_full = ctx.state_seq_get_size_ext(0, LlamaStateSeqFlags::empty());
    let t = Instant::now();
    let mut snap = vec![0u8; size_partial];
    let n = unsafe { ctx.state_seq_get_data_ext(snap.as_mut_ptr(), 0, partial) };
    println!(
        "PROBE snapshot partial_bytes={} ({:.1} MiB) written={} get_s={:.3} full_bytes={} ({:.1} MiB)",
        size_partial, size_partial as f64 / 1048576.0, n, t.elapsed().as_secs_f64(), size_full, size_full as f64 / 1048576.0
    );
    assert_eq!(n, size_partial);

    // (2) finish the prompt, generate reply 1.
    let t = Instant::now();
    decode_from(&mut ctx, &mut batch, &t1[boundary..], boundary);
    let g1 = greedy(&mut ctx, &mut batch, &model, t1.len(), gen_n);
    println!(
        "PROBE reply1 tokens={} s={:.2} text={:?}",
        g1.len(),
        t.elapsed().as_secs_f64(),
        text(&model, &g1)
    );
    println!("PROBE pos_max_after_reply1={}", ctx.kv_cache_seq_pos_max(0));

    // (3) partial removal WITHOUT restoring the snapshot: expected to be refused.
    let refused = ctx.kv_cache_seq_rm(0, Some(boundary as u32), None);
    println!(
        "PROBE seq_rm_without_restore={:?} pos_max={}",
        refused,
        ctx.kv_cache_seq_pos_max(0)
    );

    // (4) restore the snapshot, cut back to the boundary, replay prompt tail, regenerate.
    let t = Instant::now();
    let ok = unsafe { ctx.state_seq_set_data_ext(&snap, 0, partial) };
    let set_s = t.elapsed().as_secs_f64();
    let rm = ctx.kv_cache_seq_rm(0, Some(boundary as u32), None);
    println!(
        "PROBE restore ok={} set_s={:.3} seq_rm={:?} pos_max={}",
        ok,
        set_s,
        rm,
        ctx.kv_cache_seq_pos_max(0)
    );
    let t = Instant::now();
    decode_from(&mut ctx, &mut batch, &t1[boundary..], boundary);
    let first_s = t.elapsed().as_secs_f64();
    let g2 = greedy(&mut ctx, &mut batch, &model, t1.len(), gen_n);
    println!(
        "PROBE regenerate first_token_wait_s={:.3} same_as_reply1={} tokens={}",
        first_s,
        g1 == g2,
        g2.len()
    );
    if g1 != g2 {
        let d = g1.iter().zip(g2.iter()).position(|(a, b)| a != b);
        println!("PROBE regenerate DIFF at {:?}: {:?}", d, text(&model, &g2));
    }

    // (5) turn 2 by continuing the live context: only the new tokens.
    let follow = "<|im_end|>\n<|im_start|>user\nHow many satellites did the record just after that note track? Answer with the number only.<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n";
    let f = tok(&model, follow, false);
    let live = t1.len() + g2.len();
    let t = Instant::now();
    decode_from(&mut ctx, &mut batch, &f, live);
    let cont_s = t.elapsed().as_secs_f64();
    let g3 = greedy(&mut ctx, &mut batch, &model, live + f.len(), gen_n);
    println!(
        "PROBE turn2_continue new_tokens={} first_token_wait_s={:.3} reply={:?}",
        f.len(),
        cont_s,
        text(&model, &g3)
    );

    // (6) the same turn 2 on a fresh context with a full prefill (today's path).
    drop(ctx);
    let mut all: Vec<LlamaToken> = t1.clone();
    all.extend(&g2);
    all.extend(&f);
    // is the re-tokenised rendering of turn 2 the same token sequence?
    let rendered = format!("{p1}{}{follow}", text(&model, &g2));
    let retok = tok(&model, &rendered, true);
    let lcp = retok
        .iter()
        .zip(all.iter())
        .take_while(|(a, b)| a == b)
        .count();
    println!(
        "PROBE retokenise turn2 len={} live_len={} common_prefix={} identical={}",
        retok.len(),
        all.len(),
        lcp,
        retok == all
    );

    let mut ctx2 = new_ctx(&model, &backend, n_ctx);
    let t = Instant::now();
    decode_from(&mut ctx2, &mut batch, &all, 0);
    let full_s = t.elapsed().as_secs_f64();
    let g3b = greedy(&mut ctx2, &mut batch, &model, all.len(), gen_n);
    println!(
        "PROBE turn2_full_prefill tokens={} first_token_wait_s={:.2} same_reply_as_continue={}",
        all.len(),
        full_s,
        g3 == g3b
    );
    if g3 != g3b {
        let d = g3.iter().zip(g3b.iter()).position(|(a, b)| a != b);
        println!("PROBE turn2 DIFF at {:?}: full={:?}", d, text(&model, &g3b));
    }

    // (7) cost of a FULL state copy at this length (for the record; taken on ctx2).
    let size_full2 = ctx2.state_seq_get_size_ext(0, LlamaStateSeqFlags::empty());
    let t = Instant::now();
    let mut fullbuf = vec![0u8; size_full2];
    let n = unsafe {
        ctx2.state_seq_get_data_ext(fullbuf.as_mut_ptr(), 0, LlamaStateSeqFlags::empty())
    };
    let get_full_s = t.elapsed().as_secs_f64();
    let t = Instant::now();
    let ok = unsafe { ctx2.state_seq_set_data_ext(&fullbuf, 0, LlamaStateSeqFlags::empty()) };
    println!(
        "PROBE full_state bytes={} ({:.1} MiB) written={} get_s={:.2} set_ok={} set_s={:.2}",
        size_full2,
        size_full2 as f64 / 1048576.0,
        n,
        get_full_s,
        ok,
        t.elapsed().as_secs_f64()
    );
    drop(ctx2);
    println!("PROBE done");
}

#[test]
#[ignore = "needs UKH1_GATE_MODEL (vocab only, no GPU memory)"]
fn tokenizer_speed() {
    let path = PathBuf::from(std::env::var("UKH1_GATE_MODEL").expect("UKH1_GATE_MODEL"));
    let backend = LlamaBackend::init().unwrap();
    let mp = LlamaModelParams::default().with_vocab_only(true);
    let t = Instant::now();
    let model = LlamaModel::load_from_file(&backend, &path, &mp).expect("vocab load");
    println!("TOK vocab_load_s={:.2}", t.elapsed().as_secs_f64());
    for n in [10000usize, 40000, 120000] {
        let q = long_question(n * 100 / 147);
        let p = format!("<|im_start|>user\n{q}<|im_end|>\n<|im_start|>assistant\n");
        let t = Instant::now();
        let toks = tok(&model, &p, true);
        let s = t.elapsed().as_secs_f64();
        println!(
            "TOK bytes={} tokens={} s={:.3} tok_per_s={:.0} bytes_per_tok={:.2}",
            p.len(),
            toks.len(),
            s,
            toks.len() as f64 / s,
            p.len() as f64 / toks.len() as f64
        );
    }
    let prose = "The quick brown fox jumps over the lazy dog while the engineers review the timing receiver design. ".repeat(4000);
    let t = Instant::now();
    let toks = tok(&model, &prose, true);
    let s = t.elapsed().as_secs_f64();
    println!(
        "TOK prose bytes={} tokens={} s={:.3} bytes_per_tok={:.2}",
        prose.len(),
        toks.len(),
        s,
        prose.len() as f64 / toks.len() as f64
    );
}

/// Top `n` (token id, logit) of the last decoded position.
fn top_n(ctx: &LlamaContext, n: usize) -> Vec<(i32, f32)> {
    let logits = ctx.get_logits();
    let mut idx: Vec<usize> = (0..logits.len()).collect();
    idx.select_nth_unstable_by(n, |a, b| logits[*b].partial_cmp(&logits[*a]).unwrap());
    let mut top: Vec<(i32, f32)> = idx[..n].iter().map(|i| (*i as i32, logits[*i])).collect();
    top.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    top
}

/// Feed `forced` one token at a time from `pos`, recording the top 5 logits
/// BEFORE each token (so entry k is the model's view when choosing token k).
fn teacher_force(
    ctx: &mut LlamaContext,
    batch: &mut LlamaBatch,
    forced: &[LlamaToken],
    pos: usize,
) -> Vec<Vec<(i32, f32)>> {
    let mut out = Vec::new();
    for (k, t) in forced.iter().enumerate() {
        out.push(top_n(ctx, 5));
        batch.clear();
        batch.add(*t, (pos + k) as i32, &[0], true).unwrap();
        ctx.decode(batch).expect("decode forced");
    }
    out
}

/// Is a reply that differs between a continued context and a fresh prefill
/// arithmetic noise or a wrong state? Both contexts are given the SAME tokens
/// (prompt 1, reply 1, turn 2, then the same forced reply 2) and the model's
/// raw scores are compared at every step. A wrong state shows as large score
/// differences; noise shows as small ones, with the top choice flipping only
/// where the two best candidates were nearly tied.
#[test]
#[ignore = "needs the GPU and UKH1_GATE_MODEL"]
fn numerics_probe() {
    let path = PathBuf::from(std::env::var("UKH1_GATE_MODEL").expect("UKH1_GATE_MODEL"));
    let n_ctx: u32 = std::env::var("UKH1_GATE_CTX")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(131072);
    let n_tok: usize = std::env::var("UKH1_PROBE_TOKENS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(40000);
    let backend = LlamaBackend::init().unwrap();
    let mp = LlamaModelParams::default()
        .with_n_gpu_layers(99)
        .with_use_mmap(false);
    let model = LlamaModel::load_from_file(&backend, &path, &mp).expect("load");

    // thinking on (no prefill): the replies are long enough to diverge
    let q1 = long_question(n_tok * 100 / 147);
    let p1 = format!("<|im_start|>user\n{q1}<|im_end|>\n<|im_start|>assistant\n");
    let t1 = tok(&model, &p1, true);
    let follow = "<|im_end|>\n<|im_start|>user\nHow many satellites did the record just after that note track? Answer with the number only.<|im_end|>\n<|im_start|>assistant\n";
    let f = tok(&model, follow, false);
    let mut batch = LlamaBatch::new(N_BATCH, 1);

    // A: as a kept context does it (reply 1 decoded one token at a time)
    let mut a = new_ctx(&model, &backend, n_ctx);
    decode_from(&mut a, &mut batch, &t1, 0);
    let r1 = greedy(&mut a, &mut batch, &model, t1.len(), 400);
    let p2 = t1.len() + r1.len();
    decode_from(&mut a, &mut batch, &f, p2);
    let start = p2 + f.len();
    // the reply the continued context gives; it becomes the forced sequence
    let mut forced = Vec::new();
    let mut a_steps = Vec::new();
    {
        let mut sampler = LlamaSampler::chain_simple(vec![LlamaSampler::greedy()]);
        let eos = model.vocab().eos();
        for k in 0..300 {
            a_steps.push(top_n(&a, 5));
            let t = sampler.sample(&a, -1);
            if t == eos {
                a_steps.pop();
                break;
            }
            forced.push(t);
            batch.clear();
            batch.add(t, (start + k) as i32, &[0], true).unwrap();
            a.decode(&mut batch).expect("decode");
        }
    }
    println!(
        "NUM reply1_tokens={} forced_tokens={} reply2={:?}",
        r1.len(),
        forced.len(),
        text(&model, &forced)
    );
    drop(a);

    // B: a fresh context, everything before the forced reply in batches
    let mut all = t1.clone();
    all.extend(&r1);
    all.extend(&f);
    let mut b = new_ctx(&model, &backend, n_ctx);
    decode_from(&mut b, &mut batch, &all, 0);
    let b_steps = teacher_force(&mut b, &mut batch, &forced, start);
    drop(b);

    // C: a second fresh context whose PHYSICAL batch is 256 tokens instead of
    // 512 (fresh against fresh). The physical batch is min(n_batch, 512), so a
    // logical batch of 1024 changes nothing (measured: bit-identical scores);
    // 256 does.
    let mut c = {
        let p = LlamaContextParams::default()
            .with_n_ctx(NonZeroU32::new(n_ctx))
            .with_n_batch(256);
        model.new_context(&backend, p).expect("context")
    };
    let mut small = LlamaBatch::new(256, 1);
    let mut done = 0;
    while done < all.len() {
        small.clear();
        let end = (done + 256).min(all.len());
        for i in done..end {
            small
                .add(all[i], i as i32, &[0], i == all.len() - 1)
                .unwrap();
        }
        c.decode(&mut small).expect("decode");
        done = end;
    }
    let c_steps = teacher_force(&mut c, &mut small, &forced, start);
    drop(c);

    let report = |name: &str, x: &Vec<Vec<(i32, f32)>>, y: &Vec<Vec<(i32, f32)>>| {
        let mut same_top = 0usize;
        let mut max_diff = 0f32;
        let mut sum_diff = 0f64;
        let mut flips = Vec::new();
        for (k, (sx, sy)) in x.iter().zip(y.iter()).enumerate() {
            if sx[0].0 == sy[0].0 {
                same_top += 1;
            } else {
                // how close were the two best candidates where the choice flipped
                flips.push((k, sx[0].1 - sx[1].1, sy[0].1 - sy[1].1));
            }
            // difference of the score each gives to the other's top token
            let d = sx
                .iter()
                .filter_map(|(id, v)| sy.iter().find(|(j, _)| j == id).map(|(_, w)| (v - w).abs()))
                .fold(0f32, f32::max);
            max_diff = max_diff.max(d);
            sum_diff += d as f64;
        }
        println!(
            "NUM {name} steps={} same_top_choice={} max_abs_logit_diff={:.4} mean_abs_logit_diff={:.5} flips(step, gap_x, gap_y)={:?}",
            x.len().min(y.len()), same_top, max_diff, sum_diff / x.len().max(1) as f64, flips
        );
    };
    report("continued_vs_fresh", &a_steps, &b_steps);
    report("fresh_physical512_vs_fresh_physical256", &b_steps, &c_steps);
    report("continued_vs_fresh_physical256", &a_steps, &c_steps);
    let top_logit = a_steps.first().map(|s| s[0].1).unwrap_or(0.0);
    println!("NUM scale: top logit at step 0 = {top_logit:.2}");
    println!("NUM done");
}
