<script lang="ts" module>
  const paths = {
    system: 'M4 4h16q2 0 2 2v10q0 2-2 2H4q-2 0-2-2V6q0-2 2-2ZM6 8l3 3-3 3m6 0h5m-5 4v3m-5 0h10',
    media:
      'M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0Zm-7 0a3 3 0 1 1-6 0 3 3 0 1 1 6 0ZM5.5 12A6.5 6.5 0 0 1 12 5.5',
    down: 'm6 9 6 6 6-6',
    info: 'M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0ZM12 11v6m0-10v.2',
    focus: 'M9 4H4v5m11-5h5v5M4 15v5h5m6 0h5v-5M15 12a3 3 0 1 1-6 0 3 3 0 1 1 6 0Z',
    view: 'M3 5h18v14H3ZM3 14h18M9 5v9',
    full: 'M3 9V3h6m6 0h6v6m0 6v6h-6m-6 0H3v-6',
    snapshot: 'M3 7h4l2-3h6l2 3h4v13H3ZM16 13a4 4 0 1 1-8 0 4 4 0 1 1 8 0Z',
    muted: 'M3 9h4l6-5v16l-6-5H3Zm14 1 5 5m0-5-5 5',
    audio: 'M3 9h4l6-5v16l-6-5H3Zm14-1q4 4 0 8m3-11q6 7 0 14',
    display: 'M3 6h5m4 0h9M3 12h10m4 0h4M3 18h3m4 0h11M8 4h4v4H8Zm5 6h4v4h-4Zm-7 6h4v4H6Z',
    zoom: 'M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0ZM15 15l6 6M7 10h6m-3-3v6',
    capture: 'm4 3 5 18 4-8 8-4Z',
    mouse: 'M5 10a7 7 0 0 1 14 0v4a7 7 0 0 1-14 0ZM12 7v3',
    keys: 'M2 5h20v14H2ZM6 9h.2m3.8 0h.2m3.8 0h.2m3.8 0h.2M6 12h.2m3.8 0h.2m3.8 0h.2m3.8 0h.2M8 15h8',
    close: 'M6 6l12 12M6 18 18 6',
    blank: 'M2 2l20 20M8 4h13v13M3 7v11h13m-4 0v3m-5 0h10',
    logout: 'M10 4H4v16h6m-1-8h12m-5-5 5 5-5 5',
    check: 'm4 12 5 5L20 6',
  }
  export type IconName = keyof typeof paths
</script>

<script lang="ts">
  let { name, size = 17 }: { name: IconName; size?: number } = $props()
</script>

<svg
  aria-hidden="true"
  width={size}
  height={size}
  viewBox="0 0 24 24"
  fill="none"
  stroke="currentColor"
  stroke-width="1.7"
  stroke-linecap="round"
  stroke-linejoin="round"
>
  <path d={paths[name]} />
</svg>

<style>
  svg {
    display: block;
    flex: none;
  }
</style>
