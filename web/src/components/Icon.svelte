<script lang="ts" module>
  const paths = {
    shortcut: 'M9 9V6a3 3 0 1 0-3 3h12a3 3 0 1 0-3-3v12a3 3 0 1 0 3-3H6a3 3 0 1 0 3 3Z',
    server:
      'M4.5 3.5h15A1.5 1.5 0 0 1 21 5v4a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 9V5a1.5 1.5 0 0 1 1.5-1.5Zm0 10h15A1.5 1.5 0 0 1 21 15v4a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 19v-4a1.5 1.5 0 0 1 1.5-1.5ZM6.6 7h.1m-.1 10h.1',
    ports: 'M3 8h16m-4-4 4 4-4 4M21 16H5m4 4-4-4 4-4',
    down: 'm6.8 9.5 5.2 5.2 5.2-5.2',
    right: 'm9.5 6.8 5.2 5.2-5.2 5.2',
    left: 'm14.5 6.8-5.2 5.2 5.2 5.2',
    cursor: 'M4.6 3.3 20 10.6l-6.4 2.5-2.2 6.7Z',
    keys: 'M4 5h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2ZM5.8 9h.1m3.9 0h.1m4 0h.1m4 0h.1M5.8 12.4h.1m3.9 0h.1m4 0h.1m4 0h.1M8 15.6h8',
    view: 'M3 6.5h4m4 0h10M3 12h10m4 0h4m-18 5.5h6m4 0h8M7 6.5a2 2 0 1 0 4 0 2 2 0 1 0-4 0m6 5.5a2 2 0 1 0 4 0 2 2 0 1 0-4 0m-4 5.5a2 2 0 1 0 4 0 2 2 0 1 0-4 0',
    eye: 'M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7-10-7-10-7ZM8.8 12a3.2 3.2 0 1 0 6.4 0 3.2 3.2 0 1 0-6.4 0Z',
    media:
      'M2.6 12a9.4 9.4 0 1 0 18.8 0 9.4 9.4 0 1 0-18.8 0ZM9.3 12a2.7 2.7 0 1 0 5.4 0 2.7 2.7 0 1 0-5.4 0ZM5.9 12.3a6 6 0 0 1 5.9-6.4m6.3 5.8a6 6 0 0 1-5.9 6.4',
    fit: 'M8 4H4v4m12-4h4v4M4 16v4h4m8 0h4v-4M7.4 9.7h9.2v4.6H7.4z',
    camera:
      'M4.5 7h2.7l2-3h5.6l2 3h2.7a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2h-15a2 2 0 0 1-2-2V9a2 2 0 0 1 2-2ZM8 13a4 4 0 1 0 8 0 4 4 0 1 0-8 0Z',
    upKey: 'M12 20V4m-7 7 7-7 7 7',
    downKey: 'M12 4v16m-7-7 7 7 7-7',
    leftKey: 'M20 12H4m7-7-7 7 7 7',
    rightKey: 'M4 12h16m-7-7 7 7-7 7',
    enter: 'M20 5v7a2 2 0 0 1-2 2H4m5-5-5 5 5 5',
    bs: 'M9 5h10.5a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H9a2 2 0 0 1-1.5-.7L2 12l5.5-6.3A2 2 0 0 1 9 5Zm2 4 6 6m0-6-6 6',
    move: 'M12 2v20m-4-16 4-4 4 4m-8 12 4 4 4-4M2 12h20M6 8l-4 4 4 4m12-8 4 4-4 4',
    zoom: 'M3 10a7 7 0 1 0 14 0 7 7 0 1 0-14 0Zm12 5 6 6M7 10h6m-3-3v6',
    minus: 'M5 12h14',
    plus: 'M5 12h14m-7-7v14',
    activity: 'M2 12h5l3-8 4.5 16 3-8H22',
    usb: 'M12 18V3m-2.5 3L12 3l2.5 3M12 16l-6-4V9m6 4 6-4V7M5 9a1 1 0 1 0 2 0 1 1 0 1 0-2 0m12-4h2v2h-2zM10 20a2 2 0 1 0 4 0 2 2 0 1 0-4 0Z',
    info: 'M2.5 12a9.5 9.5 0 1 0 19 0 9.5 9.5 0 1 0-19 0ZM12 16.5V11m0-3.5h.1',
    full: 'M8.5 3.7H3.7v4.8M15.5 3.7h4.8v4.8M3.7 15.5v4.8h4.8m7 0h4.8v-4.8',
    shrink: 'M3.7 8.5h4.8V3.7M20.3 8.5h-4.8V3.7M8.5 20.3v-4.8H3.7m16.6 0h-4.8v4.8',
    muted: 'M3 9h4l6-5v16l-6-5H3Zm14 1 5 5m0-5-5 5',
    audio: 'M3 9h4l6-5v16l-6-5H3Zm14-1q4 4 0 8m3-11q6 7 0 14',
    mouse: 'M5 9a7 7 0 0 1 14 0v6a7 7 0 0 1-14 0zM12 6v4',
    close: 'm6 6 12 12M6 18 18 6',
    logout: 'M10 4H4v16h6m-1-8h12m-5-5 5 5-5 5',
    check: 'm4 12 5 5L20 6',
    release: 'M11 5H6a2 2 0 0 0-2 2v10a2 2 0 0 0 2 2h5m-1-7h11m-4-4 4 4-4 4',
    monitor:
      'M4 4h16a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2ZM12 17v3.5M7.5 20.5h9',
    light:
      'M7.5 12a4.5 4.5 0 1 0 9 0 4.5 4.5 0 1 0-9 0ZM12 1v2m0 18v2M1 12h2m18 0h2M4 4l1.5 1.5m13 13L20 20M20 4l-1.5 1.5m-13 13L4 20',
    dark: 'M20.8 14.4A9.2 9.2 0 0 1 9.6 3.2a9.1 9.1 0 1 0 11.2 11.2Z',
    nocable: 'm3 3 18 18M7 4h12a2 2 0 0 1 2 2v9M3 8v7a2 2 0 0 0 2 2h12m-5 0v3M8 21h8',
    text: 'M4 8V4h16v4M12 4v16m-4 0h8',
  }
  export type IconName = keyof typeof paths
</script>

<script lang="ts">
  let { name, size = 17 }: { name: IconName; size?: number } = $props()
</script>

<svg
  class={name}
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
