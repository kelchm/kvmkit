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
  } = $props()
  let canvas = $state<HTMLCanvasElement>()!,
    video = $state<HTMLVideoElement>()!
  onMount(() => {
    ready = false
    stats({ mbps: 0, fps: 0 })
    try {
      if (direct) return directVideo(canvas, stats, fallback, (value) => (ready = value))
      return webRtcVideo(
        video,
        hasAudio,
        stats,
        (e) => {
          ready = false
          failed(e)
        },
        () => signal,
      )
    } catch (e) {
      ready = false
      if (direct) fallback(false)
      else failed(e)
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
    <video id="video" bind:this={video} autoplay playsinline {muted} onplaying={() => (ready = true)}>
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
