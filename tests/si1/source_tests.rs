// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
//! SI1, read as source: the sites that need a model, a chain or a sidecar to
//! drive (the conversation path through a chat turn, the backup, the image,
//! transcode and LTX handlers), and the rules about where things are written.
//! Each test names the mutation that turns it red
//! (`temp/si1/mutations/si1-mutate.py`).

use std::path::Path;

fn read(rel: &str) -> String {
    let root = env!("CARGO_MANIFEST_DIR");
    std::fs::read_to_string(Path::new(root).join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// The code without its whitespace AND without its comment lines.
fn squeezed(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect()
}

fn src(rel: &str) -> String {
    squeezed(&read(rel))
}

/// The text from `start` up to the next `end`.
fn between<'a>(src: &'a str, start: &str, end: &str) -> &'a str {
    let at = src.find(start).unwrap_or_else(|| panic!("{start} not found"));
    let len = src[at..]
        .find(end)
        .unwrap_or_else(|| panic!("{end} not found after {start}"));
    &src[at..at + len]
}

/// How many statements begin with `what` (an assignment, not a longer name
/// that ends with it).
fn assignments(src: &str, what: &str) -> usize {
    src.match_indices(what)
        .filter(|(at, _)| matches!(src[..*at].chars().last(), Some(';') | Some('{') | Some('}')))
        .count()
}

/// Each step is in `src`, in this order.
fn in_order(src: &str, steps: &[&str]) {
    let mut from = 0;
    for step in steps {
        let at = src[from..]
            .find(step)
            .unwrap_or_else(|| panic!("missing, or out of order: {step}"));
        from += at + step.len();
    }
}

const SRV: &str = "src/api/server.rs";
const LOOP_START: &str = "letmutsession_id:Option<String>=None;";
const PLAIN_START: &str = "ifjson_msg[\"type\"]==\"session_init\"{";
const ENC_START: &str = "ifjson_msg[\"type\"]==\"encrypted_session_init\"{";
const MSG_START: &str = "ifjson_msg[\"type\"]==\"encrypted_message\"{";
const LABEL_WRITE_PLAIN: &str =
    "session_id=crate::api::session_scope::label_for_init(attempted_sid.as_deref(),job_id);";
const LABEL_WRITE_ENC: &str =
    "session_id=crate::api::session_scope::label_for_init(attempted_sid.as_deref(),parsed,);";

fn the_loop() -> String {
    let s = src(SRV);
    let at = s.find(LOOP_START).expect("the socket loop");
    s[at..].to_string()
}

#[test]
fn the_label_and_scope_are_written_only_after_the_gates() {
    // mutations: the label written at an init branch's start; a third write.
    let l = the_loop();
    assert_eq!(assignments(&l, "session_id="), 2, "the two post-gate writes only");
    assert_eq!(l.matches(LABEL_WRITE_PLAIN).count(), 1);
    assert_eq!(l.matches(LABEL_WRITE_ENC).count(), 1);
    assert_eq!(assignments(&l, "scope=Some("), 2);
    assert_eq!(l.matches("scopes.insert(").count(), 1);
    // each after its gate's refusal and the FT1 D7 job write
    let plain = between(&l, PLAIN_START, ENC_START);
    in_order(plain, &["SESSION_AUTH_DENIED", "continue;", "job_id=parsed_job_id;", LABEL_WRITE_PLAIN, "scope=Some("]);
    let enc = between(&l, ENC_START, MSG_START);
    in_order(enc, &["SESSION_AUTH_DENIED", "continue;", "job_id=parsed;", LABEL_WRITE_ENC, "scope=Some(", "scopes.insert("]);
}

#[test]
fn every_frame_before_an_inits_one_write_echoes_the_attempted_id() {
    // mutations: one error frame echoing the connection's label.
    let l = the_loop();
    let plain = between(&l, PLAIN_START, LABEL_WRITE_PLAIN);
    assert!(!plain.contains("\"session_id\":session_id"), "{plain}");
    assert_eq!(plain.matches("\"session_id\":attempted_sid.clone()").count(), 1);
    let enc = between(&l, ENC_START, MSG_START);
    // only the ack, sent after the one write, echoes the connection's label
    assert_eq!(enc.matches("\"session_id\":session_id.clone().unwrap_or_else").count(), 1, "a pre-gate frame echoes the connection's label");
    assert!(enc.contains("\"type\":\"session_init_ack\",\"status\":\"success\",\"session_id\":session_id.clone().unwrap_or_else"));
    // the denial and the six error frames
    assert_eq!(enc.matches("\"session_id\":attempted_sid.clone()").count(), 7);
    for code in ["INVALID_NONCE_SIZE", "DECRYPTION_FAILED", "INVALID_HEX_ENCODING", "INVALID_PAYLOAD", "MISSING_PAYLOAD", "ENCRYPTION_NOT_SUPPORTED", "SESSION_AUTH_DENIED"] {
        assert!(enc.contains(&format!("\"code\":\"{code}\"")), "{code}");
    }
}

#[test]
fn the_job_of_an_encrypted_frame_is_never_its_label() {
    // mutation: a gate's job from `request_job(job_id, label)`.
    let s = src(SRV);
    assert!(!s.contains("request_job(job_id,current_session_id"), "a gate reads the label as a job");
    let l = the_loop();
    assert!(l.contains("letframe_job=crate::api::session_scope::encrypted_frame_job(job_id,frame_scope.as_ref(),);"));
    assert_eq!(l.matches("ifletSome(jid)=frame_job{").count(), 2, "the settled gate and the deposit gate");
    assert!(l.contains("\"job_id\":frame_job,"), "the request carries the frame's job");
    // the cores bill `billed_job`, which never reads the label on this path
    assert_eq!(s.matches("letjob_id=request.billed_job();").count(), 2);
    let h = src("src/api/handlers.rs");
    assert!(h.contains("ifself.job_from_scope{self.job_id}else{crate::api::session_settled::request_job(self.job_id,self.session_id.as_deref())}"));
}

#[test]
fn the_request_key_is_set_after_parsing_and_never_from_json() {
    // mutations: the key assignment removed; `#[serde(skip)]` dropped.
    let l = the_loop();
    in_order(&l, &[
        "serde_json::from_value::<InferenceRequest,>(request_value)",
        "request.state_key=frame_key.clone().filter(|k|k.is_signer());",
        "request.job_from_scope=true;",
    ]);
    let h = src("src/api/handlers.rs");
    assert!(h.contains("#[serde(skip)]pubstate_key:Option<crate::api::session_scope::StateKey>,"));
    assert!(h.contains("#[serde(skip)]pubjob_from_scope:bool,"));
}

#[test]
fn every_turn_path_call_of_the_loop_takes_the_scopes_key() {
    // mutations: each of these back on the label.
    let l = the_loop();
    assert!(l.contains(".session_turn_marked(connection_keys.conn_id(),current_session_id.as_deref(),frame_key.as_ref(),frame_job,"));
    assert!(l.contains(".tool_turn_inputs(connection_keys.conn_id(),current_session_id.as_deref(),frame_key.as_ref(),frame_job,"));
    // the stored turn (store_turn and both update_session) by the key
    in_order(&l, &[
        "ifletSome(refsid)=frame_key{letsid=sid.as_str();ifstore_turn",
        ".store_turn(sid,",
        "store.update_session(sid,",
        "store.update_session(sid,",
    ]);
    // the two begin_turn() lookups
    assert_eq!(l.matches("Some(session.turn_cancel.begin_turn())").count(), 2);
    assert!(l.contains("letcancel_flag=ifletSome(refsid,)=frame_key{letstore=server.session_store.read().await;ifletSome(session)=store.get_session(sid.as_str()).await"));
    assert!(l.contains("letcancel_flag=ifletSome(refcurrent)=scope{letstore=server.session_store.read().await;ifletSome(session)=store.get_session(current.key.as_str()).await"));
    // the ack's history count: the caller's own state
    assert!(l.contains("lethistory_messages_held=server.session_history_len(init_key.as_str()).await;"));
}

#[test]
fn the_turn_functions_choose_state_by_the_key_bound_once() {
    // mutation: the store reached by the label parameter.
    let s = src(SRV);
    let marked = between(&s, "pubasyncfnsession_turn_marked(", "pubasyncfnwrite_history_summary(");
    assert!(marked.contains("let(Some(label),Some(state_key))=(session_id,state_key)else{"));
    assert!(marked.contains("letsid=state_key.as_str();"));
    // the label goes to the reuse owner and nowhere else: bound once, passed
    // twice, and never the first argument of any call
    assert_eq!(marked.matches("(Some(label),").count(), 1);
    assert_eq!(marked.matches("conn_id,label,state_key,").count(), 2);
    assert_eq!(marked.matches("(label").count(), 1, "only the binding `(Some(label),`; no call takes the label first");
    assert_eq!(marked.matches(",label,").count(), 2, "the label is passed only to the two reuse owners");
    assert!(marked.contains("hc::PendingSummary{state_key:state_key.clone(),"));
    assert!(s.contains(".set_history_summary(pending.state_key.as_str(),pending.epoch,record)"));
    let owner = between(&s, "fnreuse_owner(", "pubstructTurnInputs");
    assert!(owner.contains("letjob=job_id.or_else(||state_key.job())?;"), "the reuse owner's job is never the label");
}

#[test]
fn no_tracker_or_backup_is_handed_a_label() {
    // mutations, one each: the tool turn handed the unfiltered key; the
    // plaintext VLM bill handed a key; the image handler's tracker given
    // none; the producer's count given none; a core's backup by label.
    let s = src(SRV);
    let l = the_loop();
    assert!(l.contains("frame_job,request.state_key.clone(),request.chain_id,"), "handle_tool_turn");
    assert!(l.contains("read_images_and_bill(&server,&carried_imgs,&plaintext_prompt,frame_job,frame_key.clone().filter(|k|k.is_signer()),)"));
    assert!(l.contains("read_images_and_bill(&server,&carried_imgs,&prompt,job_id,None,)"), "the plaintext call passes None");
    assert!(!s.contains("track_conversation_message(session_id"));
    assert_eq!(s.matches("track_conversation_message(state_key,\"user\"").count(), 2);
    assert_eq!(s.matches("track_conversation_message(state_key,\"assistant\"").count(), 1);
    assert!(s.contains(".track_tokens(jid,response.tokens_usedasu64,request.state_key.clone())"));
    assert!(s.contains("letbilling=crate::api::turn_producer::JobBilling{job_id,label:None,state_key,checkpoint_manager,"));
    assert!(s.contains("label:request.session_id.clone(),state_key:request.state_key.clone(),checkpoint_manager"));
    let tp = src("src/api/turn_producer.rs");
    assert!(tp.contains(".track_tokens_ahead(jid,u64::from(tokens),self.state_key.clone(),"));
    assert!(tp.contains("cm.track_conversation_message(state_key,\"assistant\",text,false)"));
    let img = src("src/api/websocket/handlers/image_generation.rs");
    assert!(img.contains(".track_tokens(jid,image_tokens,state_key.cloned())"));
    assert_eq!(l.matches("frame_key.as_ref().filter(|k|k.is_signer()),job_id,").count(), 2, "both image generation calls");
    let cm = src("src/contracts/checkpoint_manager.rs");
    assert!(cm.contains(".publish_checkpoint(state_key,job_id,proof_hash_bytes,"), "the backup's name is the tracker's job");
    // the cores read the backup's key from `state_key` alone (user twice, assistant once)
    assert_eq!(s.matches("ifletSome(refstate_key)=request.state_key{").count(), 3);
}

#[test]
fn the_backup_key_is_set_for_the_inits_own_key() {
    // mutation: the init's backup key set for a key made from the label.
    let l = the_loop();
    assert!(l.contains("cm.set_session_recovery_public_key(&init_key,recovery_pubkey.clone(),)"));
    assert_eq!(l.matches("set_session_recovery_public_key(").count(), 1);
}

#[test]
fn every_limiter_site_counts_per_job() {
    // mutations, one each: a site back on the session label.
    let img = src("src/api/websocket/handlers/image_generation.rs");
    assert!(img.contains("letlimiter_key=crate::api::session_scope::limiter_key(job_id,session_id);"));
    assert!(img.contains("check_rate_limit(&limiter_key)"));
    assert!(img.contains("record_request(&limiter_key)"));
    for f in ["src/api/websocket/handlers/transcode.rs", "src/api/websocket/handlers/ltx.rs"] {
        let s = src(f);
        assert!(s.contains("check_rate_limit(&crate::api::session_scope::limiter_key(job_id,session_id))"), "{f} check");
        assert!(s.contains("record_request(&crate::api::session_scope::limiter_key(job_id,session_id))"), "{f} record");
        assert!(!s.contains("check_rate_limit(session_id)") && !s.contains("record_request(session_id)"), "{f}");
    }
    assert!(!img.contains("check_rate_limit(session_id)") && !img.contains("record_request(session_id)"));
}

#[test]
fn documents_need_a_session_and_nothing_is_shared() {
    // mutations: the shared fallback restored; a vector frame on no scope.
    let l = the_loop();
    assert!(!l.contains("default-rag-session"));
    assert_eq!(l.matches("letSome(vector_scope)=scope.clone()else{").count(), 2);
    assert_eq!(l.matches("letsid=vector_scope.key.as_str().to_string();").count(), 2);
}

#[test]
fn a_cancel_and_a_close_touch_only_this_connections_scopes() {
    // mutations: the cancel by the named label; the removal after the
    // fetch-only return.
    let l = the_loop();
    assert!(l.contains("lettarget=crate::api::session_scope::scope_for_label(named,&scopes,scope.as_ref(),);"));
    assert!(l.contains("store.get_session(target.key.as_str())"));
    let close = &l[l.find("info!(\"🔚WebSocketconnectionended").expect("close path")..];
    in_order(close, &[
        "ifletSome(current)=&scope{letstore=server.session_store.read().await;ifletSome(session)=store.get_session(current.key.as_str()).await{session.cancel_token.cancel();",
        ".filter(|k|!k.is_signer())",
        "store.remove_session(key.as_str())",
        "iffetch_only{",
    ]);
}

#[test]
fn clean_up_finds_state_by_the_keys_job() {
    // mutations: settlement or the sweep back on `request_job`.
    let ss = src("src/api/websocket/session_store.rs");
    assert!(ss.contains("self.remove_sessions_where(|id|{crate::api::session_scope::job_of_key(id)==Some(job_id)})"));
    let shr = src("src/api/session_history_release.rs");
    assert!(shr.contains(".remove_sessions_where(|session_id|matchjob_of_key(session_id){"));
    assert!(!shr.contains("request_job"));
}

#[test]
fn the_test_constructor_is_called_nowhere_in_src_outside_test_modules() {
    // mutation: a call of `StateKey::for_test` in the socket loop.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![root];
    let mut offenders = Vec::new();
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                // the first `#[cfg(test)]` that opens a MODULE (an attribute on a
                // single item earlier in the file does not count)
                let first_test_module = text
                    .match_indices("#[cfg(test)]")
                    .map(|(at, _)| at)
                    .find(|at| {
                        text[at + "#[cfg(test)]".len()..]
                            .trim_start()
                            .starts_with("mod ")
                    })
                    .unwrap_or(text.len());
                // any path call of a `for_test` constructor (`StateKey::for_test(`,
                // `Self::for_test(`, an alias): `::for_test(`
                for (at, _) in text.match_indices("::for_test(") {
                    let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
                    let line = &text[line_start..text[at..].find('\n').map_or(text.len(), |i| at + i)];
                    if !line.trim_start().starts_with("//") && at < first_test_module {
                        offenders.push(format!("{}: {}", path.display(), line.trim()));
                    }
                }
            }
        }
    }
    assert!(offenders.is_empty(), "{offenders:#?}");
}

#[test]
fn every_path_that_settles_a_job_clears_its_backup_state() {
    // mutations: one of the two retry paths without the removal (review L3).
    let cm = src("src/contracts/checkpoint_manager.rs");
    let prod = &cm[..cm.find("#[cfg(test)]modtests").unwrap_or(cm.len())];
    assert_eq!(
        prod.matches("checkpoint_publisher.remove_job(job_id).await;").count(),
        3,
        "drop_publisher_state_of and the two retry paths"
    );
}

#[test]
fn the_vector_logs_name_the_job_never_the_key() {
    // mutation: a log line back on the session's id (review L4).
    let rag = src("src/api/websocket/handlers/rag.rs");
    assert!(!rag.contains("session_lock.id().clone()"));
    assert_eq!(rag.matches("letsid=crate::api::session_scope::log_label(session_lock.id());").count(), 2);
    let vl = src("src/api/websocket/vector_loading.rs");
    assert!(!vl.contains("session_id=%session_id"), "a vector-loading log prints the key");
    assert!(vl.contains("session_id:crate::api::session_scope::job_of_key(session_id).map(|j|j.to_string()),"));
}

#[test]
fn a_claim_holds_its_jobs_publish_guard_and_settlement_defers_to_it() {
    // mutations: the claim without the guard; the early return for a claim
    // in flight restored (review L3, scoped check).
    let cm = src("src/contracts/checkpoint_manager.rs");
    assert!(cm.contains("_publishing:Arc::new(publisher.publish_began(job_id)),"));
    let drop_fn = between(&cm, "asyncfndrop_publisher_state_of(", "asyncfncleanup_unless_unproven(");
    assert!(!drop_fn.contains("return"), "a removal skipped for a claim in flight is never revisited");
    assert!(drop_fn.contains("self.checkpoint_publisher.remove_job(job_id).await;"));
}
