<script lang="ts">
  import { detailCrop, detailInput, detailZoom, maxZoom, minZoom } from '../lib/detail'
  import { preventNativeSwipe } from '../lib/hid-input'
  import Icon from './Icon.svelte'

  let {
    stage,
    detail,
  }: { stage: HTMLButtonElement; detail: { x: number; y: number; zoom: number } } = $props()
  let closeup = $state<HTMLCanvasElement>()
  let zoom = $state(2)

  function magnify(value: number) {
    zoom = detailZoom(value)
  }

  function inspect(spot: HTMLSpanElement) {
    const overview = stage
    const canvas = closeup
    if (!overview || !canvas) return
    const ctx = canvas.getContext('2d')
    if (!ctx) return
    overview.append(spot)
    const listeners = new AbortController()
    const { signal } = listeners
    const picture = () => overview.querySelector<HTMLCanvasElement | HTMLVideoElement>('#video')
    // Fractions keep the same target in view when the phone rotates.
    const saved = detail
    zoom = saved.zoom
    let center = { x: saved.x, y: saved.y }
    const pan = (dx: number, dy: number) => {
      const rect = picture()?.getBoundingClientRect()
      if (!rect?.width || !rect.height) return
      // Drag from the visible crop, but keep a tapped point intact through zooms.
      const crop = detailCrop(rect, canvas.getBoundingClientRect(), center, zoom)
      if (dx && crop.width < rect.width)
        center.x = Math.max(0, Math.min(1, (crop.left + crop.width / 2 + dx) / rect.width))
      if (dy && crop.height < rect.height)
        center.y = Math.max(0, Math.min(1, (crop.top + crop.height / 2 + dy) / rect.height))
    }
    const actions = { zoom: () => zoom, magnify }
    detailInput(
      overview,
      {
        ...actions,
        pan,
        tap(x, y) {
          const rect = picture()?.getBoundingClientRect()
          if (!rect?.width || !rect.height) return
          if (x < rect.left || x > rect.right || y < rect.top || y > rect.bottom) return
          center = { x: (x - rect.left) / rect.width, y: (y - rect.top) / rect.height }
        },
      },
      signal,
    )
    preventNativeSwipe(canvas, signal)
    detailInput(canvas, { ...actions, pan: (dx, dy) => pan(-dx / zoom, -dy / zoom) }, signal)

    const draw = () => {
      const source = picture()
      const pane = canvas.getBoundingClientRect()
      const rect = source?.getBoundingClientRect()
      const video = source instanceof HTMLVideoElement
      const width = video ? source.videoWidth : source?.width
      const height = video ? source.videoHeight : source?.height
      if (
        !source ||
        !width ||
        !height ||
        !rect?.width ||
        !rect.height ||
        !pane.width ||
        !pane.height ||
        (video && source.readyState < source.HAVE_CURRENT_DATA)
      ) {
        spot.hidden = true
        ctx.clearRect(0, 0, canvas.width, canvas.height)
        return
      }

      const crop = detailCrop(rect, pane, center, zoom)
      const bounds = overview.getBoundingClientRect()
      spot.hidden = false
      spot.style.left = rect.left - bounds.left + crop.left + 'px'
      spot.style.top = rect.top - bounds.top + crop.top + 'px'
      spot.style.width = crop.width + 'px'
      spot.style.height = crop.height + 'px'

      // Bound the backing store even on large, high-DPI displays.
      const scale = Math.min(devicePixelRatio, 1200 / Math.max(pane.width, pane.height))
      const w = Math.round(pane.width * scale),
        h = Math.round(pane.height * scale)
      if (canvas.width !== w) canvas.width = w
      if (canvas.height !== h) canvas.height = h
      const dw = (crop.width * zoom * w) / pane.width
      const dh = (crop.height * zoom * h) / pane.height
      ctx.clearRect(0, 0, w, h)
      ctx.drawImage(
        source,
        (crop.left * width) / rect.width,
        (crop.top * height) / rect.height,
        (crop.width * width) / rect.width,
        (crop.height * height) / rect.height,
        (w - dw) / 2,
        (h - dh) / 2,
        dw,
        dh,
      )
    }

    let frame = 0,
      last = -Infinity,
      visible = false
    function tick(now: number) {
      frame = requestAnimationFrame(tick)
      if (now - last < 1000 / 30 - 1) return
      last = now
      draw()
    }
    function update() {
      cancelAnimationFrame(frame)
      if (visible && !document.hidden && !signal.aborted) frame = requestAnimationFrame(tick)
    }
    const observer = new IntersectionObserver((entries) => {
      visible = entries[entries.length - 1].isIntersecting
      update()
    })
    observer.observe(canvas)
    document.addEventListener('visibilitychange', update, { signal })
    return () => {
      Object.assign(saved, center, { zoom })
      listeners.abort()
      observer.disconnect()
      cancelAnimationFrame(frame)
      spot.remove()
    }
  }
</script>

<div class="inspection">
  <div class="detailhead">
    <span><Icon name="zoom" />Detail</span>
    <div class="zoomtools">
      <button
        class="sq"
        aria-label="Magnify less"
        disabled={zoom <= minZoom}
        onclick={() => magnify(zoom - 0.5)}
      >
        <Icon name="minus" />
      </button>
      <output>{zoom}×</output>
      <button
        class="sq"
        aria-label="Magnify more"
        disabled={zoom >= maxZoom}
        onclick={() => magnify(zoom + 0.5)}
      >
        <Icon name="plus" />
      </button>
    </div>
  </div>
  <canvas class="closeup" bind:this={closeup} aria-label="Magnified view"></canvas>
  <div class="detailhint"><Icon name="move" size={15} />Drag to inspect</div>
  <span class="spot" hidden aria-hidden="true" {@attach inspect}><b></b><b></b><b></b><b></b></span>
</div>

<style>
  .inspection {
    container-type: size;
    display: flex;
    flex-direction: column;
    flex: 1;
    min-width: 0;
    min-height: 0;
  }
  .detailhead,
  .detailhead span,
  .zoomtools,
  .detailhint {
    display: flex;
    align-items: center;
  }
  .detailhead,
  .closeup {
    margin-inline: var(--gap);
  }
  .detailhead {
    justify-content: space-between;
    height: 58px;
    color: var(--text);
    font-weight: 560;
    font-size: 14px;
  }
  .detailhead span,
  .detailhint {
    gap: 8px;
  }
  .zoomtools button {
    width: 43px;
    height: 43px;
  }
  output {
    min-width: 36px;
    text-align: center;
    font-size: 13px;
    font-variant-numeric: tabular-nums;
  }
  .closeup {
    flex: 1;
    min-height: 0;
    min-width: 0;
    width: calc(100% - 2 * var(--gap));
    border-radius: 10px;
    background: #060709;
    box-shadow: 0 0 0 1px var(--strong);
    touch-action: none;
    user-select: none;
    cursor: grab;
  }
  .closeup:active {
    cursor: grabbing;
  }
  .detailhint {
    justify-content: center;
    height: 49px;
    font-size: 12.5px;
    color: var(--quiet);
  }
  @container (max-height: 380px) {
    .detailhead {
      height: 45px;
    }
    .detailhint {
      height: 36px;
      font-size: 12px;
    }
  }
  @container (max-width: 300px) {
    .detailhead,
    .closeup {
      margin-inline: 10px;
    }
    .closeup {
      width: calc(100% - 20px);
    }
    .detailhead {
      font-size: 13px;
      height: 49px;
    }
    .zoomtools button {
      width: 33px;
    }
    .detailhint {
      height: 40px;
      font-size: 12px;
    }
  }
  .spot {
    position: absolute;
    border: 1px solid #e4f0ff88;
    pointer-events: none;
  }
  .spot b {
    position: absolute;
    width: 10px;
    height: 10px;
    border: 2px solid #eff7ff;
    filter: drop-shadow(0 1px 2px #0a153d88);
  }
  .spot b:nth-child(1),
  .spot b:nth-child(2) {
    top: -2px;
    border-bottom: 0;
  }
  .spot b:nth-child(3),
  .spot b:nth-child(4) {
    bottom: -2px;
    border-top: 0;
  }
  .spot b:nth-child(odd) {
    left: -2px;
    border-right: 0;
  }
  .spot b:nth-child(even) {
    right: -2px;
    border-left: 0;
  }
</style>
