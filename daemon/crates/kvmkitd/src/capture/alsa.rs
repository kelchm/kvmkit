//! Clean-room Linux ALSA audio capture source wrapper.

use std::sync::Arc;

use async_trait::async_trait;
use kvmkit_core::traits::{AudioPacket, AudioSource};
use tokio::sync::broadcast;

/// Linux ALSA capture source.
///
/// Honestly reports `has_audio() == false` until real ALSA PCM-to-Opus capture is wired
/// during hardware bring-up so `/api/capabilities` never advertises audio without a live producer.
pub struct AlsaAudioSource {
    audio_tx: broadcast::Sender<AudioPacket>,
}

impl AlsaAudioSource {
    pub fn new(_device: Option<&str>) -> Arc<Self> {
        let (audio_tx, _) = broadcast::channel(64);
        Arc::new(Self { audio_tx })
    }
}

#[async_trait]
impl AudioSource for AlsaAudioSource {
    fn has_audio(&self) -> bool {
        false
    }

    fn subscribe_audio(&self) -> broadcast::Receiver<AudioPacket> {
        self.audio_tx.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alsa_source_reports_no_audio_until_pcm_opus_capture_is_wired() {
        let src = AlsaAudioSource::new(Some("hw:0,0"));
        assert!(!src.has_audio());
        let src_none = AlsaAudioSource::new(None);
        assert!(!src_none.has_audio());
    }
}
