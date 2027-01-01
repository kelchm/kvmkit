<script lang="ts">
  import type { ControlClient } from '../lib/control-client'
  import { touchpadInput } from '../lib/touchpad'
  import Icon from './Icon.svelte'

  let { control, blocked }: { control: ControlClient; blocked: boolean } = $props()
  let pad = $state<HTMLButtonElement>()!,
    left = $state<HTMLButtonElement>()!,
    right = $state<HTMLButtonElement>()!

  $effect(() => {
    if (!blocked) return touchpadInput(pad, left, right, control)
  })
</script>

<div class="touchpad-mode">
  <div class="pad-top">
    <Icon name="mouse" size={18} /> Touchpad
    <span>Tap to click</span>
  </div>
  <button
    class="touchpad"
    type="button"
    bind:this={pad}
    disabled={blocked}
    aria-label="Touchpad. Drag to move, tap to click, scroll with two fingers"
  >
    <span><Icon name="cursor" size={28} /> Drag to move</span>
  </button>
  <div class="padclick">
    <button
      class="outline"
      type="button"
      bind:this={left}
      disabled={blocked}
      title="Hold and move to drag"
    >Left click</button>
    <button class="outline" type="button" bind:this={right} disabled={blocked}>Right click</button>
  </div>
</div>

<style>
  .touchpad-mode {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-height: 0;
    padding: 13px 16px;
    gap: 14px;
    color: var(--text);
  }
  .pad-top,
  .padclick {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .pad-top {
    font-size: 15px;
    font-weight: 550;
  }
  .pad-top span {
    margin-left: auto;
    font-size: 12px;
    font-weight: 400;
    color: var(--mid);
  }
  button {
    touch-action: none;
    user-select: none;
    -webkit-touch-callout: none;
  }
  .padclick button {
    flex: 1;
    height: 46px;
    font-size: 14px;
    color: var(--text);
  }
  .touchpad,
  .touchpad:hover:enabled {
    flex: 1;
    min-height: 0;
    overflow: hidden;
    display: grid;
    place-items: center;
    background: radial-gradient(color-mix(in srgb, var(--mid) 16%, var(--chrome)) 1px, transparent 1px)
      center / 14px 14px var(--chrome);
    border: 1px solid var(--strong);
    border-radius: 12px;
    font-size: 13px;
    font-weight: 400;
    color: var(--quiet);
    padding: 0;
  }
  .touchpad span {
    pointer-events: none;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 7px;
    background: var(--chrome);
    padding: 12px;
  }
  .touchpad :global(svg) {
    color: var(--blue);
  }
  @media (orientation: landscape) {
    .touchpad-mode {
      padding: 10px;
      gap: 9px;
    }
  }
</style>
