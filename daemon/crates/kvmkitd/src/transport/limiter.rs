//! Hard global and per-principal connection caps with RAII permit release.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use thiserror::Error;

/// Maximum concurrent `/api/ws/video` streams globally across the appliance.
pub const MAX_VIDEO_GLOBAL: usize = 4;
/// Maximum concurrent `/api/ws/video` streams per authenticated principal.
pub const MAX_VIDEO_PER_PRINCIPAL: usize = 2;

/// Maximum concurrent `/api/ws/control` WebSockets globally across the appliance.
pub const MAX_CONTROL_GLOBAL: usize = 4;
/// Maximum concurrent `/api/ws/control` WebSockets per authenticated principal.
pub const MAX_CONTROL_PER_PRINCIPAL: usize = 2;

/// Maximum concurrent `/api/webrtc/offer` peers (including in-progress negotiations) globally.
pub const MAX_WEBRTC_GLOBAL: usize = 4;
/// Maximum concurrent `/api/webrtc/offer` peers (including in-progress negotiations) per principal.
pub const MAX_WEBRTC_PER_PRINCIPAL: usize = 2;

/// Transport pool tracked by [`ConnectionLimiter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TransportKind {
    Video,
    Control,
    WebRtc,
}

impl TransportKind {
    const fn limits(self) -> (usize, usize) {
        match self {
            Self::Video => (MAX_VIDEO_GLOBAL, MAX_VIDEO_PER_PRINCIPAL),
            Self::Control => (MAX_CONTROL_GLOBAL, MAX_CONTROL_PER_PRINCIPAL),
            Self::WebRtc => (MAX_WEBRTC_GLOBAL, MAX_WEBRTC_PER_PRINCIPAL),
        }
    }
}

/// Reason a transport reservation was rejected.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum LimitError {
    #[error("global connection limit reached for {0:?}")]
    GlobalLimitReached(TransportKind),
    #[error("per-principal connection limit reached for {0:?}")]
    PrincipalLimitReached(TransportKind),
}

#[derive(Debug, Default)]
struct Bucket {
    total: usize,
    per_principal: HashMap<String, usize>,
}

impl Bucket {
    fn try_acquire(
        &mut self,
        principal_id: &str,
        global_max: usize,
        per_principal_max: usize,
        kind: TransportKind,
    ) -> Result<(), LimitError> {
        let current_principal = self.per_principal.get(principal_id).copied().unwrap_or(0);
        if current_principal >= per_principal_max {
            return Err(LimitError::PrincipalLimitReached(kind));
        }
        if self.total >= global_max {
            return Err(LimitError::GlobalLimitReached(kind));
        }
        self.total += 1;
        *self
            .per_principal
            .entry(principal_id.to_string())
            .or_insert(0) += 1;
        Ok(())
    }

    fn release(&mut self, principal_id: &str) {
        self.total = self.total.saturating_sub(1);
        if let Some(count) = self.per_principal.get_mut(principal_id) {
            if *count <= 1 {
                self.per_principal.remove(principal_id);
            } else {
                *count -= 1;
            }
        }
    }
}

#[derive(Debug, Default)]
struct LimiterState {
    video: Bucket,
    control: Bucket,
    webrtc: Bucket,
}

impl LimiterState {
    fn bucket_mut(&mut self, kind: TransportKind) -> &mut Bucket {
        match kind {
            TransportKind::Video => &mut self.video,
            TransportKind::Control => &mut self.control,
            TransportKind::WebRtc => &mut self.webrtc,
        }
    }
}

/// Appliance-wide transport concurrency limiter enforcing global and per-principal bounds.
#[derive(Debug, Default)]
pub struct ConnectionLimiter {
    state: Mutex<LimiterState>,
}

impl ConnectionLimiter {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Attempt to reserve a slot in `kind` for `principal_id`.
    ///
    /// The returned [`ConnectionPermit`] automatically releases the reservation on drop.
    pub fn try_acquire(
        self: &Arc<Self>,
        kind: TransportKind,
        principal_id: &str,
    ) -> Result<ConnectionPermit, LimitError> {
        let (global_max, per_principal_max) = kind.limits();
        let mut st = self.state.lock().expect("connection limiter lock poisoned");
        st.bucket_mut(kind)
            .try_acquire(principal_id, global_max, per_principal_max, kind)?;
        Ok(ConnectionPermit {
            limiter: Arc::clone(self),
            kind,
            principal_id: principal_id.to_string(),
        })
    }

    /// Reserve a `/api/ws/video` slot before WebSocket upgrade so excess requests get `429`.
    pub fn try_acquire_video(
        self: &Arc<Self>,
        principal_id: &str,
    ) -> Result<ConnectionPermit, LimitError> {
        self.try_acquire(TransportKind::Video, principal_id)
    }

    /// Reserve a `/api/ws/control` slot before WebSocket upgrade so excess requests get `429`.
    pub fn try_acquire_control(
        self: &Arc<Self>,
        principal_id: &str,
    ) -> Result<ConnectionPermit, LimitError> {
        self.try_acquire(TransportKind::Control, principal_id)
    }

    /// Reserve a `/api/webrtc/offer` slot (including in-progress negotiation).
    pub fn try_acquire_webrtc(
        self: &Arc<Self>,
        principal_id: &str,
    ) -> Result<ConnectionPermit, LimitError> {
        self.try_acquire(TransportKind::WebRtc, principal_id)
    }

    /// Current active Direct WebSocket video viewers.
    pub fn viewers_direct(&self) -> usize {
        self.state
            .lock()
            .expect("connection limiter lock poisoned")
            .video
            .total
    }

    /// Current active WebRTC viewers (including in-progress negotiations).
    pub fn viewers_webrtc(&self) -> usize {
        self.state
            .lock()
            .expect("connection limiter lock poisoned")
            .webrtc
            .total
    }

    /// Current active control WebSocket connections.
    pub fn active_control(&self) -> usize {
        self.state
            .lock()
            .expect("connection limiter lock poisoned")
            .control
            .total
    }
}

/// RAII reservation guard returned by [`ConnectionLimiter`].
#[derive(Debug)]
pub struct ConnectionPermit {
    limiter: Arc<ConnectionLimiter>,
    kind: TransportKind,
    principal_id: String,
}

impl ConnectionPermit {
    pub fn kind(&self) -> TransportKind {
        self.kind
    }

    pub fn principal_id(&self) -> &str {
        &self.principal_id
    }
}

impl Drop for ConnectionPermit {
    fn drop(&mut self) {
        let mut st = self
            .limiter
            .state
            .lock()
            .expect("connection limiter lock poisoned");
        st.bucket_mut(self.kind).release(&self.principal_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_per_principal_and_global_caps_with_raii_release() {
        let limiter = ConnectionLimiter::new();

        // Principal A acquires 2 video streams; 3rd is rejected by per-principal limit.
        let v1 = limiter.try_acquire_video("session:aaa").unwrap();
        let v2 = limiter.try_acquire_video("session:aaa").unwrap();
        assert_eq!(
            limiter.try_acquire_video("session:aaa").unwrap_err(),
            LimitError::PrincipalLimitReached(TransportKind::Video)
        );
        assert_eq!(limiter.viewers_direct(), 2);

        // Principal B acquires 2 more -> hits global limit of 4.
        let v3 = limiter.try_acquire_video("session:bbb").unwrap();
        let v4 = limiter.try_acquire_video("session:bbb").unwrap();
        assert_eq!(limiter.viewers_direct(), 4);
        assert_eq!(
            limiter.try_acquire_video("session:ccc").unwrap_err(),
            LimitError::GlobalLimitReached(TransportKind::Video)
        );

        // Dropping one permit immediately frees both global and per-principal capacity.
        drop(v1);
        assert_eq!(limiter.viewers_direct(), 3);
        let v5 = limiter.try_acquire_video("session:ccc").unwrap();
        assert_eq!(limiter.viewers_direct(), 4);
        drop((v2, v3, v4, v5));
        assert_eq!(limiter.viewers_direct(), 0);
    }

    #[test]
    fn pools_are_independent_across_video_control_and_webrtc() {
        let limiter = ConnectionLimiter::new();
        let _v1 = limiter.try_acquire_video("token:1").unwrap();
        let _v2 = limiter.try_acquire_video("token:1").unwrap();
        let _c1 = limiter.try_acquire_control("token:1").unwrap();
        let _c2 = limiter.try_acquire_control("token:1").unwrap();
        let _w1 = limiter.try_acquire_webrtc("token:1").unwrap();
        let _w2 = limiter.try_acquire_webrtc("token:1").unwrap();

        assert_eq!(limiter.viewers_direct(), 2);
        assert_eq!(limiter.active_control(), 2);
        assert_eq!(limiter.viewers_webrtc(), 2);

        assert_eq!(
            limiter.try_acquire_control("token:1").unwrap_err(),
            LimitError::PrincipalLimitReached(TransportKind::Control)
        );
        assert_eq!(
            limiter.try_acquire_webrtc("token:1").unwrap_err(),
            LimitError::PrincipalLimitReached(TransportKind::WebRtc)
        );
    }
}
