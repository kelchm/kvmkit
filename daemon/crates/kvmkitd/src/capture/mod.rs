//! Video capture, hardware encoding, and audio capture abstractions for `kvmkitd`.

#[cfg(target_os = "linux")]
pub mod alsa;
pub mod mock;
pub mod rkmpp;
#[cfg(target_os = "linux")]
pub mod v4l2;

use std::sync::Arc;

use kvmkit_core::config::DaemonConfig;
use kvmkit_core::traits::{AudioSource, CaptureSource};

pub use mock::MockCaptureSource;

/// Build the configured video capture and audio capture sources.
///
/// Uses [`MockCaptureSource`] in `mock_mode` or on non-Linux development hosts,
/// and Linux V4L2/ALSA wrappers on Linux hardware targets.
pub fn build_capture(cfg: &DaemonConfig) -> (Arc<dyn CaptureSource>, Arc<dyn AudioSource>) {
    #[cfg(target_os = "linux")]
    if !cfg.mock_mode {
        let video: Arc<dyn CaptureSource> = v4l2::V4l2CaptureSource::new(&cfg.hardware);
        let audio: Arc<dyn AudioSource> =
            alsa::AlsaAudioSource::new(cfg.hardware.audio_device.as_deref());
        return (video, audio);
    }

    let initial_port = cfg.switch.ports.first().map(|p| p.port).unwrap_or(1);
    let mock = MockCaptureSource::new(initial_port);
    (mock.clone(), mock)
}

#[cfg(test)]
mod tests {
    use kvmkit_core::config::mock_switch_config;

    use super::*;

    #[tokio::test]
    async fn build_capture_returns_working_mock_sources_in_mock_mode() {
        let cfg = DaemonConfig {
            mock_mode: true,
            switch: mock_switch_config(),
            ..Default::default()
        };

        let (video, audio) = build_capture(&cfg);
        let st = video.status();
        assert!(st.signal);
        assert_eq!((st.width, st.height), (640, 360));
        assert!(audio.has_audio());
    }
}
