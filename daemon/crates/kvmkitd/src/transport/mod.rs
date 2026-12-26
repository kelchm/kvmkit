//! Real-time streaming and control transports (`Direct WebSocket`, `Control WebSocket`,
//! single-port ICE-lite `WebRTC` via `str0m`, and bounded connection limiters).

pub mod control_ws;
pub mod limiter;
pub mod video_ws;
pub mod webrtc;

pub use control_ws::{ControlBridge, serve_control_ws};
pub use limiter::{
    ConnectionLimiter, ConnectionPermit, LimitError, MAX_CONTROL_GLOBAL, MAX_CONTROL_PER_PRINCIPAL,
    MAX_VIDEO_GLOBAL, MAX_VIDEO_PER_PRINCIPAL, MAX_WEBRTC_GLOBAL, MAX_WEBRTC_PER_PRINCIPAL,
    TransportKind,
};
pub use video_ws::serve_video_ws;
pub use webrtc::{MAX_SDP_BYTES, WEBRTC_NEGOTIATION_TIMEOUT, WebRtcError, WebRtcManager};
