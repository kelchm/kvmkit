//! Single-port WebRTC ICE-lite transport powered by `str0m` (`rust-crypto`).
//!
//! Multiplexes all WebRTC peers (capped by [`ConnectionLimiter`], including in-progress
//! negotiations) over one bound UDP socket with zero STUN/TURN servers and zero outbound
//! network calls. Streams H.264 Annex-B frames from [`CaptureSource`] and Opus audio
//! packets from [`AudioSource`], tearing down immediately on principal cancellation or
//! 15 s ICE/DTLS negotiation timeout.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use kvmkit_core::traits::{AudioSource, CaptureSource};
use str0m::change::SdpOffer;
use str0m::format::Codec;
use str0m::media::{Frequency, MediaKind, MediaTime, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};
use thiserror::Error;
use tokio::net::UdpSocket;
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use tracing::debug;

use crate::transport::limiter::{ConnectionLimiter, ConnectionPermit};

/// Maximum accepted SDP offer payload size (64 KiB).
pub const MAX_SDP_BYTES: usize = 64 * 1024;
/// Maximum allowed ICE/DTLS handshake duration before freeing the peer slot.
pub const WEBRTC_NEGOTIATION_TIMEOUT: Duration = Duration::from_secs(15);
/// Per-peer incoming UDP datagram channel capacity.
const PEER_UDP_QUEUE_CAP: usize = 256;
/// Maximum UDP datagram buffer size.
const MAX_UDP_PACKET_BYTES: usize = 4096;

/// Errors returned by [`WebRtcManager::handle_offer`].
#[derive(Debug, Error)]
pub enum WebRtcError {
    #[error("SDP payload exceeds {MAX_SDP_BYTES} byte limit")]
    SdpTooLarge,
    #[error("invalid SDP offer: {0}")]
    InvalidSdp(String),
    #[error("WebRTC peer capacity reached")]
    CapacityExceeded,
    #[error("WebRTC negotiation failed: {0}")]
    NegotiationFailed(String),
}

type UdpPacket = (Instant, SocketAddr, Bytes);
type PeerChangeCallback = Arc<dyn Fn() + Send + Sync>;

/// Single-UDP-port ICE-lite WebRTC peer manager.
pub struct WebRtcManager {
    socket: Arc<UdpSocket>,
    local_addr: SocketAddr,
    limiter: Arc<ConnectionLimiter>,
    peers: Arc<RwLock<HashMap<u64, mpsc::Sender<UdpPacket>>>>,
    on_peer_change: Arc<Mutex<Option<PeerChangeCallback>>>,
    next_peer_id: AtomicU64,
    shutdown: CancellationToken,
}

impl WebRtcManager {
    /// Bind ONE UDP socket at `bind_addr` (`0.0.0.0:<port>` or `127.0.0.1:0`) and start
    /// the multiplexed packet demux loop. Opens zero outbound connections or STUN/TURN sockets.
    pub async fn new(
        bind_addr: SocketAddr,
        limiter: Arc<ConnectionLimiter>,
    ) -> Result<Arc<Self>, anyhow::Error> {
        let socket = Arc::new(UdpSocket::bind(bind_addr).await?);
        let local_addr = socket.local_addr()?;

        let peers: Arc<RwLock<HashMap<u64, mpsc::Sender<UdpPacket>>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let on_peer_change: Arc<Mutex<Option<PeerChangeCallback>>> = Arc::new(Mutex::new(None));
        let shutdown = CancellationToken::new();

        let reader_socket = Arc::clone(&socket);
        let reader_peers = Arc::clone(&peers);
        let reader_shutdown = shutdown.child_token();

        tokio::spawn(async move {
            let mut buf = vec![0u8; MAX_UDP_PACKET_BYTES];
            loop {
                let recv = tokio::select! {
                    biased;
                    _ = reader_shutdown.cancelled() => break,
                    res = reader_socket.recv_from(&mut buf) => res,
                };
                let (n, src_addr) = match recv {
                    Ok(v) => v,
                    Err(e) => {
                        debug!("webrtc udp recv_from error: {e}");
                        continue;
                    }
                };
                if n == 0 {
                    continue;
                }
                let now = Instant::now();
                let data = Bytes::copy_from_slice(&buf[..n]);

                // Fan out across at most `MAX_WEBRTC_GLOBAL` (4) active peers; each peer's
                // `rtc.accepts(&input)` cleanly demuxes by ICE credentials/DTLS/SRTP without
                // maintaining an unbounded or source-port-colliding address map.
                let senders: Vec<mpsc::Sender<UdpPacket>> = reader_peers
                    .read()
                    .expect("webrtc peers lock poisoned")
                    .values()
                    .cloned()
                    .collect();
                for tx in senders {
                    let _ = tx.try_send((now, src_addr, data.clone()));
                }
            }
        });

        Ok(Arc::new(Self {
            socket,
            local_addr,
            limiter,
            peers,
            on_peer_change,
            next_peer_id: AtomicU64::new(1),
            shutdown,
        }))
    }

    /// Return the actual bound local UDP socket address.
    pub fn local_udp_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Register a callback invoked whenever a WebRTC peer is added, connected, disconnected,
    /// or timed out so callers can broadcast updated `viewers_webrtc` counts.
    pub fn set_on_peer_change(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        *self
            .on_peer_change
            .lock()
            .expect("webrtc on_peer_change lock poisoned") = Some(cb);
    }

    /// Accept a browser SDP offer, reserve a WebRTC permit (including negotiation),
    /// return an ICE-lite host-only SDP answer, and stream H.264 + Opus until disconnect,
    /// 15 s negotiation timeout, or `cancel` firing.
    pub async fn handle_offer(
        &self,
        principal_id: String,
        cancel: CancellationToken,
        offer_sdp: String,
        capture: Arc<dyn CaptureSource>,
        audio: Arc<dyn AudioSource>,
    ) -> Result<String, WebRtcError> {
        self.handle_offer_with_timeout(
            principal_id,
            cancel,
            offer_sdp,
            capture,
            audio,
            WEBRTC_NEGOTIATION_TIMEOUT,
        )
        .await
    }

    pub(crate) async fn handle_offer_with_timeout(
        &self,
        principal_id: String,
        cancel: CancellationToken,
        offer_sdp: String,
        capture: Arc<dyn CaptureSource>,
        audio: Arc<dyn AudioSource>,
        negotiation_timeout: Duration,
    ) -> Result<String, WebRtcError> {
        if offer_sdp.len() > MAX_SDP_BYTES {
            return Err(WebRtcError::SdpTooLarge);
        }
        if cancel.is_cancelled() || self.shutdown.is_cancelled() {
            return Err(WebRtcError::NegotiationFailed(
                "session cancelled".to_string(),
            ));
        }

        // Reserve slot immediately so in-progress negotiations count against capacity;
        // any error before spawning automatically releases the permit on Drop.
        let permit = self
            .limiter
            .try_acquire_webrtc(&principal_id)
            .map_err(|_| WebRtcError::CapacityExceeded)?;

        let offer = SdpOffer::from_sdp_string(&offer_sdp)
            .map_err(|e| WebRtcError::InvalidSdp(e.to_string()))?;

        let now = Instant::now();
        let mut rtc = Rtc::builder()
            .set_ice_lite(true)
            .clear_codecs()
            .enable_h264(true)
            .enable_opus(true, false)
            .build(now);

        // Enumerate local host candidate addresses dynamically so DHCP/VPN interfaces
        // brought up after daemon startup are immediately offered without restarting.
        let candidate_addrs = collect_local_candidate_addrs(self.local_addr);
        for &addr in &candidate_addrs {
            if let Ok(candidate) = Candidate::host(addr, Protocol::Udp) {
                rtc.add_local_candidate(candidate);
            }
        }

        let answer = rtc
            .sdp_api()
            .accept_offer(offer)
            .map_err(|e| WebRtcError::InvalidSdp(e.to_string()))?;
        let answer_sdp = answer.to_sdp_string();

        let peer_id = self.next_peer_id.fetch_add(1, Ordering::Relaxed);
        let (udp_tx, udp_rx) = mpsc::channel(PEER_UDP_QUEUE_CAP);

        self.peers
            .write()
            .expect("webrtc peers lock poisoned")
            .insert(peer_id, udp_tx);
        notify_peer_change(&self.on_peer_change);

        let socket = Arc::clone(&self.socket);
        let peers = Arc::clone(&self.peers);
        let on_peer_change = Arc::clone(&self.on_peer_change);
        let shutdown = self.shutdown.child_token();

        tokio::spawn(async move {
            run_peer_loop(PeerLoopArgs {
                peer_id,
                rtc,
                permit,
                cancel,
                shutdown,
                socket,
                candidate_addrs,
                udp_rx,
                peers,
                on_peer_change,
                capture,
                audio,
                negotiation_timeout,
            })
            .await;
        });

        Ok(answer_sdp)
    }
}

fn notify_peer_change(slot: &Arc<Mutex<Option<PeerChangeCallback>>>) {
    let cb = slot
        .lock()
        .expect("webrtc on_peer_change lock poisoned")
        .clone();
    if let Some(cb) = cb {
        cb();
    }
}

impl Drop for WebRtcManager {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

struct PeerLoopArgs {
    peer_id: u64,
    rtc: Rtc,
    permit: ConnectionPermit,
    cancel: CancellationToken,
    shutdown: CancellationToken,
    socket: Arc<UdpSocket>,
    candidate_addrs: Vec<SocketAddr>,
    udp_rx: mpsc::Receiver<UdpPacket>,
    peers: Arc<RwLock<HashMap<u64, mpsc::Sender<UdpPacket>>>>,
    on_peer_change: Arc<Mutex<Option<PeerChangeCallback>>>,
    capture: Arc<dyn CaptureSource>,
    audio: Arc<dyn AudioSource>,
    negotiation_timeout: Duration,
}

async fn run_peer_loop(mut args: PeerLoopArgs) {
    let permit = args.permit;
    let mut video_rx = args.capture.subscribe_video();
    let mut audio_rx = args.audio.subscribe_audio();

    let mut connected = false;
    let negotiation_deadline = tokio::time::Instant::now() + args.negotiation_timeout;

    let mut video_mid: Option<Mid> = None;
    let mut video_pt: Option<Pt> = None;
    let mut audio_mid: Option<Mid> = None;
    let mut audio_pt: Option<Pt> = None;

    let mut video_base_pts_us: Option<u64> = None;
    let mut audio_base_pts_ms: Option<u64> = None;
    let mut awaiting_video_keyframe = true;

    loop {
        if !args.rtc.is_alive() {
            break;
        }

        // Drain all ready str0m outputs until it asks for a future timeout.
        let next_timeout = loop {
            match args.rtc.poll_output() {
                Ok(Output::Timeout(t)) => break t,
                Ok(Output::Transmit(tx)) => {
                    let _ = args.socket.send_to(&tx.contents, tx.destination).await;
                }
                Ok(Output::Event(ev)) => match ev {
                    Event::Connected => {
                        connected = true;
                        awaiting_video_keyframe = true;
                        notify_peer_change(&args.on_peer_change);
                        let _ = args.capture.force_idr().await;
                    }
                    Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                        args.rtc.disconnect();
                        break Instant::now();
                    }
                    Event::MediaAdded(added) => {
                        if let Some(writer) = args.rtc.writer(added.mid) {
                            match added.kind {
                                MediaKind::Video => {
                                    if let Some(pt) = writer
                                        .payload_params()
                                        .find(|p| p.spec().codec == Codec::H264)
                                        .map(|p| p.pt())
                                    {
                                        video_mid = Some(added.mid);
                                        video_pt = Some(pt);
                                    }
                                }
                                MediaKind::Audio => {
                                    if let Some(pt) = writer
                                        .payload_params()
                                        .find(|p| p.spec().codec == Codec::Opus)
                                        .map(|p| p.pt())
                                    {
                                        audio_mid = Some(added.mid);
                                        audio_pt = Some(pt);
                                    }
                                }
                            }
                        }
                    }
                    Event::KeyframeRequest(_) => {
                        let _ = args.capture.force_idr().await;
                    }
                    _ => {}
                },
                Err(e) => {
                    debug!(peer_id = args.peer_id, "str0m poll_output error: {e}");
                    args.rtc.disconnect();
                    break Instant::now();
                }
            }
        };

        if !args.rtc.is_alive() {
            break;
        }

        let now = Instant::now();
        let wait_dur = next_timeout.saturating_duration_since(now);
        let str0m_sleep = tokio::time::sleep(wait_dur);

        let can_send_video = connected && video_mid.is_some() && video_pt.is_some();
        let can_send_audio = connected && audio_mid.is_some() && audio_pt.is_some();

        tokio::select! {
            biased;
            _ = args.cancel.cancelled() => {
                args.rtc.disconnect();
                break;
            }
            _ = args.shutdown.cancelled() => {
                args.rtc.disconnect();
                break;
            }
            _ = tokio::time::sleep_until(negotiation_deadline), if !connected => {
                debug!(peer_id = args.peer_id, "webrtc negotiation timed out");
                args.rtc.disconnect();
                break;
            }
            maybe_pkt = args.udp_rx.recv() => {
                let Some((recv_at, src_addr, data)) = maybe_pkt else {
                    args.rtc.disconnect();
                    break;
                };
                if let Some(dst_addr) = select_destination_addr(&args.candidate_addrs, src_addr)
                    && let Ok(receive) = Receive::new(Protocol::Udp, src_addr, dst_addr, &data)
                {
                    let input = Input::Receive(recv_at, receive);
                    if args.rtc.accepts(&input)
                        && let Err(e) = args.rtc.handle_input(input)
                    {
                        debug!(peer_id = args.peer_id, "str0m handle_input error: {e}");
                        args.rtc.disconnect();
                        break;
                    }
                }
            }
            frame_res = video_rx.recv(), if can_send_video => {
                match frame_res {
                    Ok(frame) => {
                        if awaiting_video_keyframe && !frame.is_keyframe() {
                            continue;
                        }
                        awaiting_video_keyframe = false;
                        if let (Some(mid), Some(pt)) = (video_mid, video_pt)
                            && let Some(writer) = args.rtc.writer(mid)
                        {
                            let base = *video_base_pts_us.get_or_insert(frame.pts_us);
                            let delta_us = frame.pts_us.saturating_sub(base);
                            let rtp_90k = (u128::from(delta_us) * 90_000 / 1_000_000) as u64;
                            let mtime = MediaTime::new(rtp_90k, Frequency::NINETY_KHZ);
                            // str0m's H264Packetizer natively parses Annex-B start codes
                            // and splits NAL units into RFC 6184 STAP-A / Single-NAL / FU-A.
                            if let Err(e) = writer.write(
                                pt,
                                Instant::now(),
                                mtime,
                                frame.payload.to_vec(),
                            ) {
                                debug!(peer_id = args.peer_id, "str0m video write error: {e}");
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        awaiting_video_keyframe = true;
                        let _ = args.capture.force_idr().await;
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        args.rtc.disconnect();
                        break;
                    }
                }
            }
            audio_res = audio_rx.recv(), if can_send_audio => {
                match audio_res {
                    Ok(pkt) => {
                        if let (Some(mid), Some(pt)) = (audio_mid, audio_pt)
                            && let Some(writer) = args.rtc.writer(mid)
                        {
                            let base = *audio_base_pts_ms.get_or_insert(pkt.pts_ms);
                            let delta_ms = pkt.pts_ms.saturating_sub(base);
                            let rtp_48k = delta_ms.saturating_mul(48);
                            let mtime = MediaTime::new(rtp_48k, Frequency::FORTY_EIGHT_KHZ);
                            if let Err(e) = writer.write(
                                pt,
                                Instant::now(),
                                mtime,
                                pkt.payload.to_vec(),
                            ) {
                                debug!(peer_id = args.peer_id, "str0m audio write error: {e}");
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => {}
                }
            }
            _ = str0m_sleep => {
                if let Err(e) = args.rtc.handle_input(Input::Timeout(Instant::now())) {
                    debug!(peer_id = args.peer_id, "str0m timeout error: {e}");
                    args.rtc.disconnect();
                    break;
                }
            }
        }
    }

    // Remove peer and release the limiter permit before notifying listeners so
    // `viewers_webrtc()` already reflects the decremented count inside the callback.
    args.peers
        .write()
        .expect("webrtc peers lock poisoned")
        .remove(&args.peer_id);
    drop(permit);
    notify_peer_change(&args.on_peer_change);
}

fn select_destination_addr(candidates: &[SocketAddr], src_addr: SocketAddr) -> Option<SocketAddr> {
    if src_addr.ip().is_loopback()
        && let Some(&c) = candidates
            .iter()
            .find(|c| c.ip().is_loopback() && c.is_ipv4() == src_addr.is_ipv4())
    {
        return Some(c);
    }
    candidates
        .iter()
        .copied()
        .find(|c| c.is_ipv4() == src_addr.is_ipv4() && !c.ip().is_loopback())
        .or_else(|| {
            candidates
                .iter()
                .copied()
                .find(|c| c.is_ipv4() == src_addr.is_ipv4())
        })
        .or_else(|| candidates.first().copied())
}

/// Enumerate local host candidate addresses for the bound UDP socket using purely local
/// OS interface queries (zero outbound packets, zero STUN/TURN, zero DNS).
fn collect_local_candidate_addrs(local_addr: SocketAddr) -> Vec<SocketAddr> {
    if !local_addr.ip().is_unspecified() {
        return vec![local_addr];
    }

    let port = local_addr.port();
    let want_v4 = local_addr.is_ipv4();
    let mut addrs = Vec::new();

    #[cfg(unix)]
    {
        for ip in enumerate_unix_interface_ips(want_v4) {
            let sa = SocketAddr::new(ip, port);
            if !addrs.contains(&sa) {
                addrs.push(sa);
            }
        }
    }

    // Always include loopback fallback when bound to an unspecified wildcard address.
    let loopback = if want_v4 {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)
    } else {
        SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port)
    };
    if !addrs.contains(&loopback) {
        addrs.push(loopback);
    }
    addrs
}

#[cfg(unix)]
fn enumerate_unix_interface_ips(want_v4: bool) -> Vec<IpAddr> {
    let mut out = Vec::new();
    let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `getifaddrs` allocates a linked list freed by `freeifaddrs` before return.
    if unsafe { libc::getifaddrs(&mut ifap) } != 0 || ifap.is_null() {
        return out;
    }

    let mut cur = ifap;
    while !cur.is_null() {
        // SAFETY: `cur` is a valid node within the `getifaddrs` list.
        let ifa = unsafe { &*cur };
        if !ifa.ifa_addr.is_null() && (ifa.ifa_flags & libc::IFF_UP as u32) != 0 {
            // SAFETY: `ifa_addr` is non-null; `read_unaligned` avoids UB if `sockaddr`
            // is less aligned than `sockaddr_in` / `sockaddr_in6`.
            let family = i32::from(unsafe { std::ptr::read_unaligned(ifa.ifa_addr).sa_family });
            if want_v4 && family == libc::AF_INET {
                let sin =
                    unsafe { std::ptr::read_unaligned(ifa.ifa_addr.cast::<libc::sockaddr_in>()) };
                let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                if !ip.is_unspecified() && !ip.is_link_local() && !ip.is_multicast() {
                    out.push(IpAddr::V4(ip));
                }
            } else if !want_v4 && family == libc::AF_INET6 {
                let sin6 =
                    unsafe { std::ptr::read_unaligned(ifa.ifa_addr.cast::<libc::sockaddr_in6>()) };
                let ip = Ipv6Addr::from(sin6.sin6_addr.s6_addr);
                let is_link_local = (ip.segments()[0] & 0xffc0) == 0xfe80;
                if !ip.is_unspecified() && !is_link_local && !ip.is_multicast() {
                    out.push(IpAddr::V6(ip));
                }
            }
        }
        cur = ifa.ifa_next;
    }

    // SAFETY: `ifap` was returned by `getifaddrs`.
    unsafe {
        libc::freeifaddrs(ifap);
    }
    out
}

#[cfg(test)]
mod tests {
    use str0m::media::Direction;

    use super::*;
    use crate::capture::MockCaptureSource;

    fn make_client_offer() -> (Rtc, str0m::change::SdpPendingOffer, String, SocketAddr) {
        let std_sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let client_addr = std_sock.local_addr().unwrap();
        drop(std_sock);

        let mut client = Rtc::builder()
            .clear_codecs()
            .enable_h264(true)
            .enable_opus(true, false)
            .build(Instant::now());
        client.add_local_candidate(Candidate::host(client_addr, Protocol::Udp).unwrap());
        let mut sdp = client.sdp_api();
        let _v = sdp.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        let _a = sdp.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None);
        let (offer, pending) = sdp.apply().expect("offer generated");
        (client, pending, offer.to_sdp_string(), client_addr)
    }

    #[tokio::test]
    async fn offer_answer_is_ice_lite_host_only_without_stun_or_turn() {
        let limiter = ConnectionLimiter::new();
        let mgr = WebRtcManager::new("127.0.0.1:0".parse().unwrap(), Arc::clone(&limiter))
            .await
            .expect("bind webrtc udp");
        let capture = MockCaptureSource::new(1);
        let cancel = CancellationToken::new();

        let (_client, _pending, offer_sdp, _addr) = make_client_offer();
        let answer_sdp = mgr
            .handle_offer(
                "session:test".to_string(),
                cancel.child_token(),
                offer_sdp,
                capture.clone(),
                capture.clone(),
            )
            .await
            .expect("handle_offer succeeds");

        // Must advertise ICE-lite and host candidate on the single bound UDP port, with zero STUN/TURN.
        assert!(
            answer_sdp.contains("a=ice-lite"),
            "answer missing ice-lite:\n{answer_sdp}"
        );
        assert!(
            answer_sdp.contains(" typ host"),
            "answer missing host candidate:\n{answer_sdp}"
        );
        assert!(!answer_sdp.contains(" typ srflx"));
        assert!(!answer_sdp.contains(" typ relay"));
        assert!(answer_sdp.contains(&mgr.local_udp_addr().port().to_string()));
        assert_eq!(limiter.viewers_webrtc(), 1);

        // Cancelling principal immediately disconnects and releases the permit.
        cancel.cancel();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while limiter.viewers_webrtc() != 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "webrtc permit was not released after cancellation"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn rejects_oversize_sdp_and_enforces_capacity_and_timeout() {
        let limiter = ConnectionLimiter::new();
        let mgr = WebRtcManager::new("127.0.0.1:0".parse().unwrap(), Arc::clone(&limiter))
            .await
            .expect("bind webrtc udp");
        let capture = MockCaptureSource::new(1);

        // > 64 KiB SDP rejected cleanly without leaking permit.
        let huge = "a".repeat(MAX_SDP_BYTES + 1);
        assert!(matches!(
            mgr.handle_offer(
                "session:big".to_string(),
                CancellationToken::new(),
                huge,
                capture.clone(),
                capture.clone(),
            )
            .await,
            Err(WebRtcError::SdpTooLarge)
        ));
        assert_eq!(limiter.viewers_webrtc(), 0);

        // Negotiation timeout releases the in-progress permit cleanly.
        let (_c1, _p1, offer1, _) = make_client_offer();
        let _ans1 = mgr
            .handle_offer_with_timeout(
                "session:timeout".to_string(),
                CancellationToken::new(),
                offer1,
                capture.clone(),
                capture.clone(),
                Duration::from_millis(80),
            )
            .await
            .expect("first offer accepted");
        assert_eq!(limiter.viewers_webrtc(), 1);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while limiter.viewers_webrtc() != 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed-out negotiation did not release permit"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // Per-principal cap of 2 rejects 3rd concurrent offer with CapacityExceeded.
        let cancel = CancellationToken::new();
        let (_, _, o1, _) = make_client_offer();
        let (_, _, o2, _) = make_client_offer();
        let (_, _, o3, _) = make_client_offer();
        let _ = mgr
            .handle_offer(
                "session:cap".to_string(),
                cancel.child_token(),
                o1,
                capture.clone(),
                capture.clone(),
            )
            .await
            .unwrap();
        let _ = mgr
            .handle_offer(
                "session:cap".to_string(),
                cancel.child_token(),
                o2,
                capture.clone(),
                capture.clone(),
            )
            .await
            .unwrap();
        assert!(matches!(
            mgr.handle_offer(
                "session:cap".to_string(),
                cancel.child_token(),
                o3,
                capture.clone(),
                capture.clone(),
            )
            .await,
            Err(WebRtcError::CapacityExceeded)
        ));
        cancel.cancel();
    }

    #[tokio::test]
    async fn loopback_str0m_client_connects_and_receives_media() {
        let limiter = ConnectionLimiter::new();
        let mgr = WebRtcManager::new("127.0.0.1:0".parse().unwrap(), Arc::clone(&limiter))
            .await
            .expect("bind server udp");
        let capture = MockCaptureSource::new(1);
        let cancel = CancellationToken::new();

        // Bind a real loopback UDP socket for the str0m client peer.
        let client_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let client_addr = client_sock.local_addr().unwrap();

        let mut client = Rtc::builder()
            .clear_codecs()
            .enable_h264(true)
            .enable_opus(true, false)
            .build(Instant::now());
        client.add_local_candidate(Candidate::host(client_addr, Protocol::Udp).unwrap());
        let mut sdp = client.sdp_api();
        let _v = sdp.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        let _a = sdp.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None);
        let (offer, pending) = sdp.apply().unwrap();

        let answer_sdp = mgr
            .handle_offer(
                "session:loopback".to_string(),
                cancel.child_token(),
                offer.to_sdp_string(),
                capture.clone(),
                capture.clone(),
            )
            .await
            .expect("server accepts offer");
        let answer = str0m::change::SdpAnswer::from_sdp_string(&answer_sdp).unwrap();
        client.sdp_api().accept_answer(pending, answer).unwrap();

        let mut connected = false;
        let mut got_video = false;
        let mut got_audio = false;
        let mut buf = vec![0u8; 4096];
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);

        while tokio::time::Instant::now() < deadline && !(connected && got_video && got_audio) {
            let next_timeout = loop {
                match client.poll_output().unwrap() {
                    Output::Timeout(t) => break t,
                    Output::Transmit(tx) => {
                        client_sock
                            .send_to(&tx.contents, tx.destination)
                            .await
                            .unwrap();
                    }
                    Output::Event(Event::Connected) => {
                        connected = true;
                    }
                    Output::Event(Event::MediaData(data)) => {
                        if !data.data.is_empty() {
                            match data.params.spec().codec {
                                Codec::H264 => got_video = true,
                                Codec::Opus => got_audio = true,
                                _ => {}
                            }
                        }
                    }
                    Output::Event(_) => {}
                }
            };
            if connected && got_video && got_audio {
                break;
            }
            let wait = next_timeout
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(50));
            tokio::select! {
                res = client_sock.recv_from(&mut buf) => {
                    let (n, src) = res.unwrap();
                    if let Ok(rec) = Receive::new(Protocol::Udp, src, client_addr, &buf[..n]) {
                        let _ = client.handle_input(Input::Receive(Instant::now(), rec));
                    }
                }
                _ = tokio::time::sleep(wait) => {
                    let _ = client.handle_input(Input::Timeout(Instant::now()));
                }
            }
        }

        assert!(
            connected,
            "client did not complete ICE-lite + DTLS handshake"
        );
        assert!(got_video, "client did not receive H.264 video over WebRTC");
        assert!(got_audio, "client did not receive Opus audio over WebRTC");

        cancel.cancel();
    }

    #[tokio::test]
    async fn two_concurrent_loopback_peers_connect_receive_media_and_trigger_peer_change_callback()
    {
        let limiter = ConnectionLimiter::new();
        let mgr = WebRtcManager::new("127.0.0.1:0".parse().unwrap(), Arc::clone(&limiter))
            .await
            .expect("bind server udp");
        let observed_counts: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));
        {
            let lim = Arc::clone(&limiter);
            let counts = Arc::clone(&observed_counts);
            mgr.set_on_peer_change(Arc::new(move || {
                counts.lock().unwrap().push(lim.viewers_webrtc());
            }));
        }

        let capture = MockCaptureSource::new(1);
        let cancel = CancellationToken::new();

        async fn run_client(
            mgr: Arc<WebRtcManager>,
            capture: Arc<MockCaptureSource>,
            principal: &str,
            cancel: CancellationToken,
        ) {
            let client_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let client_addr = client_sock.local_addr().unwrap();

            let mut client = Rtc::builder()
                .clear_codecs()
                .enable_h264(true)
                .enable_opus(true, false)
                .build(Instant::now());
            client.add_local_candidate(Candidate::host(client_addr, Protocol::Udp).unwrap());
            let mut sdp = client.sdp_api();
            let _v = sdp.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
            let _a = sdp.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None);
            let (offer, pending) = sdp.apply().unwrap();

            let answer_sdp = mgr
                .handle_offer(
                    principal.to_string(),
                    cancel,
                    offer.to_sdp_string(),
                    capture.clone(),
                    capture.clone(),
                )
                .await
                .expect("server accepts offer");
            let answer = str0m::change::SdpAnswer::from_sdp_string(&answer_sdp).unwrap();
            client.sdp_api().accept_answer(pending, answer).unwrap();

            let mut connected = false;
            let mut got_video = false;
            let mut got_audio = false;
            let mut buf = vec![0u8; 4096];
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);

            while tokio::time::Instant::now() < deadline && !(connected && got_video && got_audio) {
                let next_timeout = loop {
                    match client.poll_output().unwrap() {
                        Output::Timeout(t) => break t,
                        Output::Transmit(tx) => {
                            client_sock
                                .send_to(&tx.contents, tx.destination)
                                .await
                                .unwrap();
                        }
                        Output::Event(Event::Connected) => connected = true,
                        Output::Event(Event::MediaData(data)) => {
                            if !data.data.is_empty() {
                                match data.params.spec().codec {
                                    Codec::H264 => got_video = true,
                                    Codec::Opus => got_audio = true,
                                    _ => {}
                                }
                            }
                        }
                        Output::Event(_) => {}
                    }
                };
                if connected && got_video && got_audio {
                    break;
                }
                let wait = next_timeout
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(50));
                tokio::select! {
                    res = client_sock.recv_from(&mut buf) => {
                        let (n, src) = res.unwrap();
                        if let Ok(rec) = Receive::new(Protocol::Udp, src, client_addr, &buf[..n]) {
                            let _ = client.handle_input(Input::Receive(Instant::now(), rec));
                        }
                    }
                    _ = tokio::time::sleep(wait) => {
                        let _ = client.handle_input(Input::Timeout(Instant::now()));
                    }
                }
            }
            assert!(connected, "{principal}: did not connect");
            assert!(got_video, "{principal}: did not receive H.264 video");
            assert!(got_audio, "{principal}: did not receive Opus audio");
        }

        let ((), ()) = tokio::join!(
            run_client(
                Arc::clone(&mgr),
                Arc::clone(&capture),
                "session:peer-a",
                cancel.child_token()
            ),
            run_client(
                Arc::clone(&mgr),
                Arc::clone(&capture),
                "session:peer-b",
                cancel.child_token()
            ),
        );

        assert_eq!(limiter.viewers_webrtc(), 2);

        cancel.cancel();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while limiter.viewers_webrtc() != 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "concurrent peers did not release permits"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // Wait briefly for the final post-drop callback to record 0.
        let cb_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while observed_counts.lock().unwrap().last().copied() != Some(0) {
            assert!(
                tokio::time::Instant::now() < cb_deadline,
                "on_peer_change callback did not observe final 0 count: {:?}",
                *observed_counts.lock().unwrap()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(observed_counts.lock().unwrap().contains(&2));
    }
}
