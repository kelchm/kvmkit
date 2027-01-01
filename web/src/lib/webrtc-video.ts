import { postWebRtcOffer } from './api'
import type { StreamStats } from './direct-video'

function gather(peer: RTCPeerConnection, signal: AbortSignal) {
  return new Promise<void>((resolve) => {
    const finish = () => {
      clearTimeout(timer)
      peer.onicegatheringstatechange = null
      signal.removeEventListener('abort', finish)
      resolve()
    }
    const timer = setTimeout(finish, 3000)
    signal.addEventListener('abort', finish)
    peer.onicegatheringstatechange = () => {
      if (peer.iceGatheringState === 'complete') finish()
    }
    if (signal.aborted || peer.iceGatheringState === 'complete') finish()
  })
}

export function webRtcVideo(
  video: HTMLVideoElement,
  audio: boolean,
  stats: (value: StreamStats) => void,
  failed: (error: unknown) => void,
  hasSignal: () => boolean,
  drawn: () => void,
) {
  if (
    typeof video.requestVideoFrameCallback !== 'function' &&
    typeof video.getVideoPlaybackQuality !== 'function'
  )
    throw new Error('This browser cannot track WebRTC video frames.')
  const peer = new RTCPeerConnection({ iceServers: [] })
  const controller = new AbortController()
  const { signal } = controller
  const stream = new MediaStream()
  video.srcObject = stream
  if (typeof video.requestVideoFrameCallback === 'function') {
    const frame = () => {
      if (signal.aborted) return
      drawn()
      callback = video.requestVideoFrameCallback(frame)
    }
    let callback = video.requestVideoFrameCallback(frame)
    signal.addEventListener('abort', () => video.cancelVideoFrameCallback(callback))
  } else {
    // Audio can keep timeupdate firing while the last picture is frozen.
    let presented = 0
    video.addEventListener(
      'timeupdate',
      () => {
        const { totalVideoFrames, droppedVideoFrames } = video.getVideoPlaybackQuality()
        const next = totalVideoFrames - droppedVideoFrames
        if (next > presented) drawn()
        presented = next
      },
      { signal },
    )
  }
  peer.ontrack = ({ track }) => stream.addTrack(track)
  function connectionFailed() {
    fail(new Error('WebRTC unavailable. Check UDP access.'))
  }
  peer.onconnectionstatechange = () => {
    if (peer.connectionState === 'failed') connectionFailed()
  }
  peer.oniceconnectionstatechange = () => {
    if (peer.iceConnectionState === 'failed') connectionFailed()
  }
  // The daemon gives ICE 15 s. Allow time for gathering and the first frame.
  // A peer can remain in "connecting" when its UDP route is blocked.
  let playing = false
  let waitingSince = hasSignal() ? performance.now() : undefined
  video.addEventListener('playing', () => (playing = true), { signal })
  async function negotiate() {
    peer.addTransceiver('video', { direction: 'recvonly' })
    if (audio) peer.addTransceiver('audio', { direction: 'recvonly' })
    await peer.setLocalDescription(await peer.createOffer())
    await gather(peer, signal)
    signal.throwIfAborted()
    const answer = await postWebRtcOffer(peer.localDescription!.sdp, signal)
    signal.throwIfAborted()
    await peer.setRemoteDescription({ type: 'answer', sdp: answer.sdp })
  }
  let last = performance.now(),
    bytes = 0,
    frames = 0
  const timer = window.setInterval(async () => {
    if (!playing) {
      const now = performance.now()
      if (!hasSignal()) waitingSince = undefined
      else if (now - (waitingSince ??= now) >= 20000) {
        if (peer.iceConnectionState === 'checking' || peer.connectionState === 'connecting')
          return connectionFailed()
        return fail(new Error('WebRTC video did not start.'))
      }
    }
    const report = await peer.getStats().catch(() => null)
    if (signal.aborted) return
    report?.forEach((row) => {
      if (row.type !== 'inbound-rtp' || row.kind !== 'video') return
      const now = performance.now()
      const dt = now - last
      const nextBytes = typeof row.bytesReceived === 'number' ? row.bytesReceived : bytes
      const nextFrames = typeof row.framesDecoded === 'number' ? row.framesDecoded : frames
      if (dt > 0) {
        stats({
          mbps: (Math.max(0, nextBytes - bytes) * 8) / dt / 1000,
          fps: (Math.max(0, nextFrames - frames) * 1000) / dt,
        })
      }
      bytes = nextBytes
      frames = nextFrames
      last = now
    })
  }, 1000)
  function close() {
    if (signal.aborted) return
    controller.abort()
    clearInterval(timer)
    peer.ontrack = null
    peer.onconnectionstatechange = null
    peer.oniceconnectionstatechange = null
    peer.onicegatheringstatechange = null
    for (const track of stream.getTracks()) track.stop()
    peer.close()
    video.srcObject = null
  }
  function fail(error: unknown) {
    if (signal.aborted) return
    close()
    failed(error)
  }
  void negotiate().catch(fail)
  return close
}
