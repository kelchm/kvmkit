//! Clean-room Linux ALSA audio capture source wrapper.

#![cfg(target_os = "linux")]

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use kvmkit_core::traits::{AudioPacket, AudioSource};
use tokio::sync::broadcast;

/// Linux ALSA capture source. Degrades cleanly with `has_audio() == false` if no
/// ALSA capture PCM device is present on the board.
pub struct AlsaAudioSource {
    available: bool,
    audio_tx: broadcast::Sender<AudioPacket>,
}

impl AlsaAudioSource {
    pub fn new(device: Option<&str>) -> Arc<Self> {
        let (audio_tx, _) = broadcast::channel(64);
        let available = device.is_some_and(alsa_pcm_present);
        Arc::new(Self {
            available,
            audio_tx,
        })
    }
}

/// Check whether the configured ALSA capture PCM character node exists under `/dev/snd/`.
fn alsa_pcm_present(device: &str) -> bool {
    // Parse `hw:C,D` / `plughw:C,D` -> `/dev/snd/pcmC{C}D{D}c`
    let rest = device
        .strip_prefix("hw:")
        .or_else(|| device.strip_prefix("plughw:"))
        .unwrap_or(device);
    let mut parts = rest.split(',');
    let (Some(card), Some(dev)) = (parts.next(), parts.next()) else {
        return Path::new("/dev/snd/pcmC0D0c").exists();
    };
    let (Ok(c), Ok(d)) = (card.parse::<u32>(), dev.parse::<u32>()) else {
        return false;
    };
    Path::new(&format!("/dev/snd/pcmC{c}D{d}c")).exists()
}

#[async_trait]
impl AudioSource for AlsaAudioSource {
    fn has_audio(&self) -> bool {
        self.available
    }

    fn subscribe_audio(&self) -> broadcast::Receiver<AudioPacket> {
        self.audio_tx.subscribe()
    }
}
