//! Read-only Prometheus `/metrics` renderer and router exposing strictly the fixed
//! numeric allowlist defined in `docs/design/security-architecture.md`.
//!
//! Switch port labels, usernames, client IPs, tokens, and error strings are never exported.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use axum::Router;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use prometheus_client::encoding::text::encode;
use prometheus_client::encoding::{EncodeLabelSet, EncodeLabelValue, LabelValueEncoder};
use prometheus_client::metrics::counter::Counter;
use prometheus_client::metrics::family::Family;
use prometheus_client::metrics::gauge::Gauge;
use prometheus_client::registry::Registry;

/// Prometheus exposition content type.
pub const PROMETHEUS_CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// Active immutable OS slot reported on `kvmkit_os_slot{slot="a"|"b"}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OsSlot {
    A,
    B,
}

impl EncodeLabelValue for OsSlot {
    fn encode(&self, encoder: &mut LabelValueEncoder) -> Result<(), fmt::Error> {
        let val = match self {
            Self::A => "a",
            Self::B => "b",
        };
        EncodeLabelValue::encode(&val, encoder)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ViewerTransport {
    Direct,
    WebRtc,
}

impl EncodeLabelValue for ViewerTransport {
    fn encode(&self, encoder: &mut LabelValueEncoder) -> Result<(), fmt::Error> {
        let val = match self {
            Self::Direct => "direct",
            Self::WebRtc => "webrtc",
        };
        EncodeLabelValue::encode(&val, encoder)
    }
}

#[derive(Debug, Clone, Hash, PartialEq, Eq, EncodeLabelSet)]
struct TransportLabels {
    transport: ViewerTransport,
}

#[derive(Debug, Clone, Hash, PartialEq, Eq, EncodeLabelSet)]
struct SlotLabels {
    slot: OsSlot,
}

/// Strictly numeric operational snapshot rendered by [`render_metrics`].
///
/// Intentionally contains zero port labels, usernames, IP addresses, tokens, or error strings.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricsSnapshot {
    pub hdmi_signal: bool,
    pub hdmi_width: u16,
    pub hdmi_height: u16,
    pub hdmi_fps: u16,
    pub viewers_direct: usize,
    pub viewers_webrtc: usize,
    /// `true` when USB gadget UDC is configured (or running in mock mode), `false` otherwise.
    pub usb_udc_configured: bool,
    pub hid_write_stalls_total: u64,
    pub os_slot: Option<OsSlot>,
    pub os_committed: bool,
    pub verity_errors_total: u64,
    pub tls_cert_expiry_seconds: i64,
    pub host_mem_used_bytes: u64,
    pub host_mem_total_bytes: u64,
    pub host_soc_temp_celsius: f64,
}

impl Default for MetricsSnapshot {
    fn default() -> Self {
        Self {
            hdmi_signal: false,
            hdmi_width: 0,
            hdmi_height: 0,
            hdmi_fps: 0,
            viewers_direct: 0,
            viewers_webrtc: 0,
            usb_udc_configured: false,
            hid_write_stalls_total: 0,
            os_slot: None,
            os_committed: false,
            verity_errors_total: 0,
            tls_cert_expiry_seconds: 0,
            host_mem_used_bytes: 0,
            host_mem_total_bytes: 0,
            host_soc_temp_celsius: 0.0,
        }
    }
}

/// Render [`MetricsSnapshot`] into Prometheus text exposition format using strictly the
/// fixed security-architecture allowlist.
pub fn render_metrics(snap: &MetricsSnapshot) -> String {
    let mut registry = Registry::default();

    let hdmi_signal = Gauge::<i64>::default();
    hdmi_signal.set(i64::from(snap.hdmi_signal));
    registry.register(
        "kvmkit_hdmi_signal",
        "HDMI video signal lock state (1 = locked, 0 = no signal)",
        hdmi_signal,
    );

    let hdmi_width = Gauge::<i64>::default();
    hdmi_width.set(i64::from(snap.hdmi_width));
    registry.register(
        "kvmkit_hdmi_width",
        "Current HDMI video width in pixels",
        hdmi_width,
    );

    let hdmi_height = Gauge::<i64>::default();
    hdmi_height.set(i64::from(snap.hdmi_height));
    registry.register(
        "kvmkit_hdmi_height",
        "Current HDMI video height in pixels",
        hdmi_height,
    );

    let hdmi_fps = Gauge::<i64>::default();
    hdmi_fps.set(i64::from(snap.hdmi_fps));
    registry.register(
        "kvmkit_hdmi_fps",
        "Current HDMI video frame rate in frames per second",
        hdmi_fps,
    );

    let active_viewers = Family::<TransportLabels, Gauge<i64>>::default();
    active_viewers
        .get_or_create(&TransportLabels {
            transport: ViewerTransport::Direct,
        })
        .set(snap.viewers_direct as i64);
    active_viewers
        .get_or_create(&TransportLabels {
            transport: ViewerTransport::WebRtc,
        })
        .set(snap.viewers_webrtc as i64);
    registry.register(
        "kvmkit_active_viewers",
        "Active video viewers by transport",
        active_viewers,
    );

    let usb_udc_state = Gauge::<i64>::default();
    usb_udc_state.set(i64::from(snap.usb_udc_configured));
    registry.register(
        "kvmkit_usb_udc_state",
        "USB gadget UDC state (1 = configured/mock, 0 = detached/other)",
        usb_udc_state,
    );

    let hid_write_stalls = Counter::<u64>::default();
    hid_write_stalls.inc_by(snap.hid_write_stalls_total);
    registry.register(
        "kvmkit_hid_write_stalls",
        "Cumulative USB HID report write stalls or timeouts",
        hid_write_stalls,
    );

    let os_slot = Family::<SlotLabels, Gauge<i64>>::default();
    os_slot
        .get_or_create(&SlotLabels { slot: OsSlot::A })
        .set(i64::from(snap.os_slot == Some(OsSlot::A)));
    os_slot
        .get_or_create(&SlotLabels { slot: OsSlot::B })
        .set(i64::from(snap.os_slot == Some(OsSlot::B)));
    registry.register("kvmkit_os_slot", "Active immutable OS slot", os_slot);

    let os_committed = Gauge::<i64>::default();
    os_committed.set(i64::from(snap.os_committed));
    registry.register(
        "kvmkit_os_committed",
        "Whether the active OS slot is committed (1 = committed, 0 = trial)",
        os_committed,
    );

    let verity_errors = Counter::<u64>::default();
    verity_errors.inc_by(snap.verity_errors_total);
    registry.register(
        "kvmkit_verity_errors",
        "Cumulative dm-verity verification error count",
        verity_errors,
    );

    let tls_cert_expiry = Gauge::<i64>::default();
    tls_cert_expiry.set(snap.tls_cert_expiry_seconds);
    registry.register(
        "kvmkit_tls_cert_expiry_seconds",
        "Seconds remaining until active TLS certificate expiration",
        tls_cert_expiry,
    );

    let host_mem_used = Gauge::<i64>::default();
    host_mem_used.set(snap.host_mem_used_bytes.min(i64::MAX as u64) as i64);
    registry.register(
        "kvmkit_host_mem_used_bytes",
        "Appliance host memory used in bytes",
        host_mem_used,
    );

    let host_mem_total = Gauge::<i64>::default();
    host_mem_total.set(snap.host_mem_total_bytes.min(i64::MAX as u64) as i64);
    registry.register(
        "kvmkit_host_mem_total_bytes",
        "Appliance host total memory in bytes",
        host_mem_total,
    );

    let host_soc_temp = Gauge::<f64, AtomicU64>::default();
    let temp = if snap.host_soc_temp_celsius.is_finite() {
        snap.host_soc_temp_celsius
    } else {
        0.0
    };
    host_soc_temp.set(temp);
    registry.register(
        "kvmkit_host_soc_temp_celsius",
        "Appliance SoC temperature in degrees Celsius",
        host_soc_temp,
    );

    let mut out = String::new();
    encode(&mut out, &registry).expect("in-memory prometheus encoding cannot fail");
    out
}

/// Build the dedicated read-only `/metrics` router serving ONLY `GET /metrics`.
pub fn metrics_router(provider: Arc<dyn Fn() -> MetricsSnapshot + Send + Sync>) -> Router {
    Router::new().route(
        "/metrics",
        get(move || {
            let provider = Arc::clone(&provider);
            async move {
                let body = render_metrics(&provider());
                let mut resp: Response = (StatusCode::OK, body).into_response();
                resp.headers_mut().insert(
                    CONTENT_TYPE,
                    HeaderValue::from_static(PROMETHEUS_CONTENT_TYPE),
                );
                resp.headers_mut()
                    .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
                resp
            }
        }),
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    use super::*;

    #[test]
    fn renders_exact_allowlist_and_nothing_else() {
        let snap = MetricsSnapshot {
            hdmi_signal: true,
            hdmi_width: 1920,
            hdmi_height: 1080,
            hdmi_fps: 60,
            viewers_direct: 2,
            viewers_webrtc: 1,
            usb_udc_configured: true,
            hid_write_stalls_total: 7,
            os_slot: Some(OsSlot::B),
            os_committed: true,
            verity_errors_total: 0,
            tls_cert_expiry_seconds: 86_400,
            host_mem_used_bytes: 256 * 1024 * 1024,
            host_mem_total_bytes: 1024 * 1024 * 1024,
            host_soc_temp_celsius: 47.5,
        };

        let text = render_metrics(&snap);

        assert!(text.contains("kvmkit_hdmi_signal 1\n"));
        assert!(text.contains("kvmkit_hdmi_width 1920\n"));
        assert!(text.contains("kvmkit_hdmi_height 1080\n"));
        assert!(text.contains("kvmkit_hdmi_fps 60\n"));
        assert!(text.contains("kvmkit_active_viewers{transport=\"direct\"} 2\n"));
        assert!(text.contains("kvmkit_active_viewers{transport=\"webrtc\"} 1\n"));
        assert!(text.contains("kvmkit_usb_udc_state 1\n"));
        assert!(text.contains("kvmkit_hid_write_stalls_total 7\n"));
        assert!(text.contains("kvmkit_os_slot{slot=\"a\"} 0\n"));
        assert!(text.contains("kvmkit_os_slot{slot=\"b\"} 1\n"));
        assert!(text.contains("kvmkit_os_committed 1\n"));
        assert!(text.contains("kvmkit_verity_errors_total 0\n"));
        assert!(text.contains("kvmkit_tls_cert_expiry_seconds 86400\n"));
        assert!(text.contains("kvmkit_host_mem_used_bytes 268435456\n"));
        assert!(text.contains("kvmkit_host_mem_total_bytes 1073741824\n"));
        assert!(text.contains("kvmkit_host_soc_temp_celsius 47.5\n"));

        // Verify ZERO unexpected sample series exist outside the strict allowlist.
        let sample_names: BTreeSet<String> = text
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(|l| {
                l.split(|c: char| c == '{' || c.is_whitespace())
                    .next()
                    .unwrap()
                    .to_string()
            })
            .collect();

        let expected: BTreeSet<String> = [
            "kvmkit_hdmi_signal",
            "kvmkit_hdmi_width",
            "kvmkit_hdmi_height",
            "kvmkit_hdmi_fps",
            "kvmkit_active_viewers",
            "kvmkit_usb_udc_state",
            "kvmkit_hid_write_stalls_total",
            "kvmkit_os_slot",
            "kvmkit_os_committed",
            "kvmkit_verity_errors_total",
            "kvmkit_tls_cert_expiry_seconds",
            "kvmkit_host_mem_used_bytes",
            "kvmkit_host_mem_total_bytes",
            "kvmkit_host_soc_temp_celsius",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        assert_eq!(sample_names, expected);
    }

    #[test]
    fn unknown_os_slot_renders_zero_for_both_slots() {
        let text = render_metrics(&MetricsSnapshot::default());
        assert!(text.contains("kvmkit_os_slot{slot=\"a\"} 0\n"));
        assert!(text.contains("kvmkit_os_slot{slot=\"b\"} 0\n"));
    }

    #[tokio::test]
    async fn metrics_router_serves_only_get_metrics() {
        let app = metrics_router(Arc::new(|| MetricsSnapshot {
            hdmi_signal: true,
            hdmi_width: 640,
            hdmi_height: 360,
            hdmi_fps: 30,
            ..MetricsSnapshot::default()
        }));

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/metrics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get(CONTENT_TYPE).unwrap(),
            PROMETHEUS_CONTENT_TYPE
        );
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let body = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(body.contains("kvmkit_hdmi_signal 1\n"));

        // Any other path must return 404.
        let not_found = app
            .oneshot(
                Request::builder()
                    .uri("/api/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(not_found.status(), StatusCode::NOT_FOUND);
    }
}
