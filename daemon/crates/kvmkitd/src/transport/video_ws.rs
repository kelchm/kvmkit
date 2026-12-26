//! Direct WebCodecs binary H.264 WebSocket transport (`/api/ws/video`).
//!
//! Enforces a strictly bounded per-viewer ring (max 4 access units / max 2 MiB),
//! drops stale inter-frames on slow links and resumes at the next IDR keyframe,
//! applies a 5 s write deadline per frame, rejects oversized client messages (> 1 KiB),
//! and closes immediately on principal cancellation.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, close_code};
use futures_util::{SinkExt, StreamExt};
use kvmkit_core::protocol::BinaryVideoFrame;
use kvmkit_core::traits::CaptureSource;
use tokio::sync::{Notify, broadcast};
use tokio_util::sync::CancellationToken;
use tracing::debug;

use crate::transport::limiter::ConnectionPermit;

/// Maximum buffered access units per direct video viewer.
pub const VIDEO_RING_MAX_FRAMES: usize = 4;
/// Maximum buffered payload bytes per direct video viewer (2 MiB).
pub const VIDEO_RING_MAX_BYTES: usize = 2 * 1024 * 1024;
/// Per-frame WebSocket write deadline.
pub const VIDEO_WRITE_DEADLINE: Duration = Duration::from_secs(5);
/// Maximum accepted client-to-server WebSocket message size (1 KiB).
pub const VIDEO_MAX_CLIENT_MSG_BYTES: usize = 1024;

/// Strictly bounded outbound video ring that drops stale inter-frames and waits for the next IDR.
#[derive(Debug, Default)]
pub struct BoundedVideoRing {
    queue: VecDeque<BinaryVideoFrame>,
    total_bytes: usize,
    awaiting_keyframe: bool,
    dropped_frames: u64,
}

impl BoundedVideoRing {
    pub fn new() -> Self {
        Self {
            queue: VecDeque::with_capacity(VIDEO_RING_MAX_FRAMES),
            total_bytes: 0,
            awaiting_keyframe: true,
            dropped_frames: 0,
        }
    }

    /// Mark that the underlying broadcast channel lagged, discarding stale inter-frames until next IDR.
    pub fn mark_lagged(&mut self) {
        self.dropped_frames = self.dropped_frames.saturating_add(self.queue.len() as u64);
        self.queue.clear();
        self.total_bytes = 0;
        self.awaiting_keyframe = true;
    }

    /// Push a new frame into the bounded ring.
    ///
    /// Returns `true` if a frame was dropped and an IDR refresh is advisable.
    pub fn push(&mut self, frame: BinaryVideoFrame) -> bool {
        let frame_bytes = frame.payload.len();
        if frame_bytes > VIDEO_RING_MAX_BYTES {
            self.dropped_frames = self.dropped_frames.saturating_add(1);
            self.awaiting_keyframe = true;
            return true;
        }

        if self.awaiting_keyframe {
            if !frame.is_keyframe() {
                self.dropped_frames = self.dropped_frames.saturating_add(1);
                return false;
            }
            // Fresh IDR resets the ring cleanly.
            self.queue.clear();
            self.total_bytes = 0;
            self.awaiting_keyframe = false;
            self.total_bytes = frame_bytes;
            self.queue.push_back(frame);
            return false;
        }

        if frame.is_keyframe() {
            // If capacity is exceeded, clear the entire obsolete queue so we never leave
            // orphaned inter-frames whose reference IDR was evicted.
            if self.queue.len() >= VIDEO_RING_MAX_FRAMES
                || self.total_bytes.saturating_add(frame_bytes) > VIDEO_RING_MAX_BYTES
            {
                self.dropped_frames = self.dropped_frames.saturating_add(self.queue.len() as u64);
                self.queue.clear();
                self.total_bytes = 0;
            }
            self.total_bytes = self.total_bytes.saturating_add(frame_bytes);
            self.queue.push_back(frame);
            return false;
        }

        // Inter-frame: if full, drop it and wait for the next IDR so H.264 decode stays clean.
        if self.queue.len() >= VIDEO_RING_MAX_FRAMES
            || self.total_bytes.saturating_add(frame_bytes) > VIDEO_RING_MAX_BYTES
        {
            self.dropped_frames = self.dropped_frames.saturating_add(1);
            self.awaiting_keyframe = true;
            return true;
        }

        self.total_bytes = self.total_bytes.saturating_add(frame_bytes);
        self.queue.push_back(frame);
        false
    }

    pub fn pop_front(&mut self) -> Option<BinaryVideoFrame> {
        let frame = self.queue.pop_front()?;
        self.total_bytes = self.total_bytes.saturating_sub(frame.payload.len());
        Some(frame)
    }

    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn awaiting_keyframe(&self) -> bool {
        self.awaiting_keyframe
    }

    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames
    }
}

fn client_msg_oversize(msg: &Message) -> bool {
    let len = match msg {
        Message::Text(t) => t.len(),
        Message::Binary(b) => b.len(),
        Message::Ping(p) => p.len(),
        Message::Pong(p) => p.len(),
        Message::Close(_) => 0,
    };
    len > VIDEO_MAX_CLIENT_MSG_BYTES
}

/// Serve an authenticated `/api/ws/video` connection until disconnect, error, write timeout,
/// oversize client message, or principal cancellation.
///
/// The caller acquires `permit` via `ConnectionLimiter::try_acquire_video` prior to HTTP upgrade
/// so capacity violations return `429 Too Many Requests` cleanly before switching protocols.
pub async fn serve_video_ws(
    ws: WebSocket,
    permit: ConnectionPermit,
    cancel: CancellationToken,
    capture: Arc<dyn CaptureSource>,
) {
    let _permit = permit;
    let mut video_rx = capture.subscribe_video();
    let _ = capture.force_idr().await;

    let ring = Arc::new(Mutex::new(BoundedVideoRing::new()));
    let notify = Arc::new(Notify::new());
    let pump_cancel = cancel.child_token();

    // Dedicated drainer keeps reading from the broadcast channel even while a slow TCP peer
    // blocks on `ws_tx.send(...)`, ensuring bounded memory and zero backpressure on capture.
    let pump_ring = Arc::clone(&ring);
    let pump_notify = Arc::clone(&notify);
    let pump_capture = Arc::clone(&capture);
    let pump_token = pump_cancel.child_token();
    let pump_task = tokio::spawn(async move {
        loop {
            let recv_res = tokio::select! {
                biased;
                _ = pump_token.cancelled() => break,
                res = video_rx.recv() => res,
            };
            match recv_res {
                Ok(frame) => {
                    let need_idr = {
                        let mut guard = pump_ring.lock().expect("video ring lock poisoned");
                        guard.push(frame)
                    };
                    pump_notify.notify_one();
                    if need_idr {
                        let _ = pump_capture.force_idr().await;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    {
                        let mut guard = pump_ring.lock().expect("video ring lock poisoned");
                        guard.mark_lagged();
                    }
                    let _ = pump_capture.force_idr().await;
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    let (mut ws_tx, mut ws_rx) = ws.split();
    let (rx_done_tx, mut rx_done_rx) =
        tokio::sync::oneshot::channel::<Option<(u16, &'static str)>>();
    let rx_token = pump_cancel.child_token();

    // Dedicated reader validates client message caps and close frames without cancelling
    // an in-flight binary video frame write on `ws_tx`.
    let rx_task = tokio::spawn(async move {
        let mut close_reason = None;
        loop {
            let incoming = tokio::select! {
                biased;
                _ = rx_token.cancelled() => break,
                msg = ws_rx.next() => msg,
            };
            match incoming {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(msg)) => {
                    if client_msg_oversize(&msg) {
                        close_reason = Some((close_code::SIZE, "client message too large"));
                        break;
                    }
                }
            }
        }
        let _ = rx_done_tx.send(close_reason);
    });

    let mut close_code_opt: Option<(u16, &'static str)> = None;

    loop {
        let next_frame = {
            let mut guard = ring.lock().expect("video ring lock poisoned");
            guard.pop_front()
        };

        if let Some(frame) = next_frame {
            let payload = frame.encode();
            let send_outcome = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    close_code_opt = Some((close_code::POLICY, "session revoked"));
                    break;
                }
                rx_res = &mut rx_done_rx => {
                    close_code_opt = rx_res.ok().flatten();
                    break;
                }
                res = tokio::time::timeout(VIDEO_WRITE_DEADLINE, ws_tx.send(Message::Binary(payload))) => res,
            };

            match send_outcome {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    debug!("video ws send failed: {e}");
                    break;
                }
                Err(_) => {
                    debug!(
                        "video ws write exceeded {:?} deadline",
                        VIDEO_WRITE_DEADLINE
                    );
                    close_code_opt = Some((close_code::POLICY, "write timeout"));
                    break;
                }
            }
        } else {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    close_code_opt = Some((close_code::POLICY, "session revoked"));
                    break;
                }
                rx_res = &mut rx_done_rx => {
                    close_code_opt = rx_res.ok().flatten();
                    break;
                }
                _ = notify.notified() => {}
            }
        }
    }

    pump_cancel.cancel();
    let _ = pump_task.await;
    let _ = rx_task.await;

    if let Some((code, reason)) = close_code_opt {
        let _ = tokio::time::timeout(
            Duration::from_millis(250),
            ws_tx.send(Message::Close(Some(CloseFrame {
                code,
                reason: reason.into(),
            }))),
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use kvmkit_core::protocol::VIDEO_FLAG_KEYFRAME;

    use super::*;

    fn mk_frame(keyframe: bool, pts_us: u64, size: usize) -> BinaryVideoFrame {
        BinaryVideoFrame {
            flags: if keyframe { VIDEO_FLAG_KEYFRAME } else { 0 },
            pts_us,
            width: 640,
            height: 360,
            payload: Bytes::from(vec![0xAA; size]),
        }
    }

    #[test]
    fn ring_waits_for_initial_keyframe_and_drops_interframes_when_full() {
        let mut ring = BoundedVideoRing::new();
        assert!(ring.awaiting_keyframe());

        // Inter-frame before initial IDR is dropped.
        assert!(!ring.push(mk_frame(false, 1, 100)));
        assert!(ring.is_empty());

        // IDR unlocks ring.
        assert!(!ring.push(mk_frame(true, 2, 1000)));
        assert!(!ring.awaiting_keyframe());
        assert_eq!(ring.len(), 1);

        // Fill remaining 3 slots with P-frames.
        assert!(!ring.push(mk_frame(false, 3, 1000)));
        assert!(!ring.push(mk_frame(false, 4, 1000)));
        assert!(!ring.push(mk_frame(false, 5, 1000)));
        assert_eq!(ring.len(), VIDEO_RING_MAX_FRAMES);

        // 5th inter-frame overflows: dropped and switches ring to awaiting_keyframe.
        assert!(ring.push(mk_frame(false, 6, 1000)));
        assert!(ring.awaiting_keyframe());

        // Subsequent P-frame while awaiting keyframe is dropped even after draining a slot.
        let _ = ring.pop_front();
        assert!(!ring.push(mk_frame(false, 7, 1000)));
        assert!(ring.awaiting_keyframe());

        // Next IDR clears stale frames and resumes cleanly.
        assert!(!ring.push(mk_frame(true, 8, 2048)));
        assert!(!ring.awaiting_keyframe());
        assert_eq!(ring.len(), 1);
        assert_eq!(ring.total_bytes(), 2048);
        assert_eq!(ring.pop_front().unwrap().pts_us, 8);
    }

    #[test]
    fn ring_enforces_2mib_byte_cap() {
        let mut ring = BoundedVideoRing::new();
        let one_mib = 1024 * 1024;
        assert!(!ring.push(mk_frame(true, 1, one_mib)));
        assert!(!ring.push(mk_frame(false, 2, one_mib)));
        assert_eq!(ring.total_bytes(), 2 * one_mib);

        // Another inter-frame would exceed 2 MiB -> dropped and awaits IDR.
        assert!(ring.push(mk_frame(false, 3, 16)));
        assert!(ring.awaiting_keyframe());
        assert!(ring.total_bytes() <= VIDEO_RING_MAX_BYTES);

        // Oversized single frame (> 2 MiB) is rejected to uphold memory cap.
        assert!(ring.push(mk_frame(true, 4, VIDEO_RING_MAX_BYTES + 1)));
        assert!(ring.total_bytes() <= VIDEO_RING_MAX_BYTES);
    }

    #[test]
    fn keyframe_overflow_clears_entire_queue_without_leaving_orphaned_pframes() {
        let mut ring = BoundedVideoRing::new();
        assert!(!ring.push(mk_frame(true, 1, 1000))); // IDR1
        assert!(!ring.push(mk_frame(false, 2, 500))); // P2
        assert!(!ring.push(mk_frame(false, 3, 500))); // P3
        assert!(!ring.push(mk_frame(false, 4, 500))); // P4
        assert_eq!(ring.len(), VIDEO_RING_MAX_FRAMES);
        assert_eq!(ring.dropped_frames(), 0);

        // Pushing IDR5 when queue is full must clear [IDR1, P2, P3, P4] completely so ONLY [IDR5] remains.
        assert!(!ring.push(mk_frame(true, 5, 1200)));
        assert_eq!(ring.len(), 1);
        assert_eq!(ring.total_bytes(), 1200);
        assert_eq!(ring.dropped_frames(), 4);
        let remaining = ring.pop_front().expect("IDR5 present");
        assert_eq!(remaining.pts_us, 5);
        assert!(remaining.is_keyframe());
        assert!(ring.is_empty());

        // Byte-cap overflow on a new keyframe also clears the entire obsolete queue.
        let one_mib = 1024 * 1024;
        assert!(!ring.push(mk_frame(true, 10, one_mib)));
        assert!(!ring.push(mk_frame(false, 11, 512 * 1024)));
        assert!(!ring.push(mk_frame(true, 12, one_mib)));
        assert_eq!(ring.len(), 1);
        assert_eq!(ring.total_bytes(), one_mib);
        assert_eq!(ring.dropped_frames(), 6);
        assert_eq!(ring.pop_front().expect("IDR12 present").pts_us, 12);
    }
}
