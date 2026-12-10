// Copyright (c) 2025 Fabstir
// SPDX-License-Identifier: BUSL-1.1
use futures::stream::Stream;
use serde::{Deserialize, Serialize};
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::sync::mpsc;

/// CC1 (plan D1): the receipt of one frame. The consumer that writes the frame
/// to its client CONFIRMS it right after the write returned without error; the
/// producer counts the frame (the bill, the proof, the stored text) only then.
/// A receipt that is dropped unconfirmed means the frame was not sent.
#[derive(Clone, Default)]
pub struct FrameReceipt(std::sync::Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>>);

impl FrameReceipt {
    /// A receipt and the producer's end of it.
    pub fn pending() -> (FrameReceipt, tokio::sync::oneshot::Receiver<()>) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        (
            FrameReceipt(std::sync::Arc::new(std::sync::Mutex::new(Some(tx)))),
            rx,
        )
    }

    /// The frame was written to the client. A second call does nothing.
    pub fn confirm(&self) {
        if let Some(tx) = self.0.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = tx.send(());
        }
    }
}

impl std::fmt::Debug for FrameReceipt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FrameReceipt")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamingResponse {
    pub content: String,
    pub tokens: u32,
    pub finish_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chain_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chain_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_token: Option<String>,
    /// TC1 (plan D11): the parsed changes that ride on this frame, on a
    /// tool-calling (`messages`) turn. Never serialised from here: the encrypted
    /// WebSocket path seals them into `payload.parsed`.
    #[serde(skip)]
    pub parsed: Option<Vec<serde_json::Value>>,
    /// CC1 (plan D1): present on a frame that carries tokens. See [`FrameReceipt`].
    #[serde(skip)]
    pub receipt: Option<FrameReceipt>,
    /// TC1 (plan D11): the final parsed message, on the last response of a
    /// tool-calling turn. Sealed into the `encrypted_response`'s `payload.message`.
    #[serde(skip)]
    pub message: Option<serde_json::Value>,
    /// DX1 (plan D3): on the last frame of a reply that was stopped because
    /// the session's deposit is used up. Never serialised: the consumer reads
    /// it and marks its `stream_end`; the frame's own `finish_reason` stays
    /// "stop".
    #[serde(skip)]
    pub deposit_stop: bool,
}

pub struct StreamingHandler {
    receiver: mpsc::Receiver<StreamingResponse>,
}

impl StreamingHandler {
    pub fn new(receiver: mpsc::Receiver<StreamingResponse>) -> Self {
        Self { receiver }
    }
}

impl Stream for StreamingHandler {
    type Item = Result<StreamingResponse, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.receiver.poll_recv(cx) {
            Poll::Ready(Some(response)) => Poll::Ready(Some(Ok(response))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

pub fn format_sse(response: &StreamingResponse) -> String {
    if response.finish_reason.as_deref() == Some("stop") {
        "data: [DONE]\n\n".to_string()
    } else {
        format!(
            "data: {}\n\n",
            serde_json::to_string(response).unwrap_or_default()
        )
    }
}

pub fn format_websocket_message(msg_type: &str, content: serde_json::Value) -> String {
    serde_json::json!({
        "type": msg_type,
        "content": content,
    })
    .to_string()
}
