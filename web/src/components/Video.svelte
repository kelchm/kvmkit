<script lang="ts">
  import { onMount } from 'svelte'
  import { directVideo, type StreamStats } from '../lib/direct-video'
  import { webRtcVideo } from '../lib/webrtc-video'
  import type { Rect } from '../lib/hid-input'
  let {
    direct,
    signal,
    hasAudio,
    muted,
    rect,
    stats,
    failed,
    fallback,
    ready = $bindable(),
    resume = $bindable(),
  }: {
    direct: boolean
    signal: boolean
    hasAudio: boolean
    muted: boolean
    rect: Rect
    stats: (s: StreamStats) => void
    failed: (e: unknown) => void
    fallback: (played: boolean) => void
    ready: boolean
    resume: (() => Promise<void>) | undefined
  } = $props()
  let canvas = $state<HTMLCanvasElement>()!,
    video = $state<HTMLVideoElement>()!
  $effect(() => {
    if (!signal) ready = false
  })

  onMount(() => {
    ready = false
    resume = undefined
    stats({ mbps: 0, fps: 0 })
    // A quiet socket need not close. Expire the last picture independently
    // of transport retries, using actual draws rather than incoming bytes.
    const player = video
    let lastFrame = -Infinity
    function drawn() {
      // WebKit can deliver video frame callbacks for a paused MediaStream.
      if (player?.paused) return
      lastFrame = performance.now()
      ready = signal
    }
    const watchdog = window.setInterval(() => {
      if (performance.now() - lastFrame > 2000) ready = false
    }, 1000)
    let stop: (() => void) | undefined
    let callback: number | undefined
    try {
      if (direct) {
        stop = directVideo(canvas, stats, fallback, (value) => {
          if (value) drawn()
          else ready = false
        })
      } else {
        stop = webRtcVideo(
          player,
          hasAudio,
          stats,
          (e) => {
            ready = false
            failed(e)
          },
          () => signal,
        )
        if (typeof player.requestVideoFrameCallback === 'function') {
          const frame = () => {
            drawn()
            callback = player.requestVideoFrameCallback(frame)
          }
          callback = player.requestVideoFrameCallback(frame)
        } else {
          player.addEventListener('timeupdate', drawn)
        }
      }
    } catch (e) {
      ready = false
      if (direct) fallback(false)
      else failed(e)
    }
    return () => {
      clearInterval(watchdog)
      if (callback !== undefined) player.cancelVideoFrameCallback(callback)
      player?.removeEventListener('timeupdate', drawn)
      stop?.()
    }
  })
</script>

<div
  style:left={rect.left + 'px'}
  style:top={rect.top + 'px'}
  style:width={rect.width + 'px'}
  style:height={rect.height + 'px'}
>
  {#if direct}
    <canvas id="video" width="0" height="0" bind:this={canvas} data-rendered={ready}></canvas>
  {:else}
    <video
      id="video"
      bind:this={video}
      autoplay
      playsinline
      {muted}
      onpause={() => {
        ready = false
        resume = () => video.play()
      }}
      onplaying={() => (resume = undefined)}
    >
      <track kind="captions" />
    </video>
  {/if}
</div>

<style>
  div {
    position: absolute;
    pointer-events: none;
  }
  canvas,
  video {
    display: block;
    width: 100%;
    height: 100%;
  }
</style>
