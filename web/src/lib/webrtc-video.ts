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
) {
  const peer = new RTCPeerConnection({ iceServers: [] })
  const controller = new AbortController()
  const { signal } = controller
  const stream = new MediaStream()
  video.srcObject = stream
  peer.ontrack = ({ track }) => stream.addTrack(track)
  peer.onconnectionstatechange = () => {
    if (peer.connectionState === 'failed') fail(new Error('WebRTC connection failed'))
  }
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
    controller.abort()
    clearInterval(timer)
    peer.ontrack = null
    peer.onconnectionstatechange = null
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
