<script lang="ts">
  import type { Capabilities } from '../lib/types'
  import type { Scale } from '../lib/hid-input'
  import { resetLayout, shortcuts, shortcutKeys, type Layout } from '../lib/layout-prefs'
  import Icon from './Icon.svelte'

  let {
    caps,
    mobile,
    layout = $bindable(),
    zoom,
    scale,
    transport,
    selectTransport,
    muted,
    audio,
    relative = $bindable(),
    snapshot,
    signal,
    focus,
    fullscreen,
    full,
    fps,
    openKeys,
    openPorts,
  }: {
    caps: Capabilities
    mobile: boolean
    layout: Layout
    zoom: Scale
    scale: (v: Scale) => void
    transport: string
    selectTransport: (v: string) => void
    muted: boolean
    audio: () => void
    relative: boolean
    snapshot: () => void
    signal: boolean
    focus: () => void
    fullscreen: () => void
    full: boolean
    fps: number
    openKeys: () => void
    openPorts: () => void
  } = $props()
  let customize = $state(false)
</script>

<div class="scroller">
  {#if customize && !mobile}
    <section>
      {#if caps.switch_ports.length}
        <h3>Desktop ports</h3>
        <div class="seg">
          {#each ['dropdown', 'bar', 'hidden'] as const as mode}
            <button
              class={{ on: layout.switch === mode }}
              aria-pressed={layout.switch === mode}
              onclick={() => (layout.switch = mode)}
            >
              {mode}
            </button>
          {/each}
        </div>
      {/if}
      <h3>Status bar</h3>
      <div class="seg">
        {#each ['standard', 'minimal', 'hidden'] as const as mode}
          <button
            class={{ on: layout.status === mode }}
            aria-pressed={layout.status === mode}
            onclick={() => (layout.status = mode)}
          >
            {mode}
          </button>
        {/each}
      </div>
      <h3>Desktop shortcuts</h3>
      {#each shortcutKeys as name}
        {#if (name !== 'media' || caps.has_virtual_media) && (name !== 'fullscreen' || document.fullscreenEnabled)}
          <label>
            <input type="checkbox" bind:checked={layout.visible[name]} />{shortcuts[name]}
          </label>
        {/if}
      {/each}
      <div class="row">
        <button onclick={() => (layout = resetLayout())}>Reset</button><button
          class="primary"
          onclick={() => (customize = false)}
        >
          Done
        </button>
      </div>
    </section>
  {:else}
    <section>
      <h3>Picture size</h3>
      <div class="seg">
        {#each ['Fit', 50, 100, 200] as const as val}
          <button
            class={{ on: zoom === val }}
            aria-pressed={zoom === val}
            onclick={() => scale(val)}
          >
            {val === 'Fit' ? val : val + '%'}
          </button>
        {/each}
      </div>
      {#if mobile}
        <h3>While viewing</h3>
        <div class="seg">
          {#each [false, true] as detail}
            <button
              class={{ on: layout.detail === detail }}
              aria-pressed={layout.detail === detail}
              onclick={() => {
                layout.detail = detail
                scale('Fit')
              }}
            >
              {detail ? 'Detail' : 'Full frame'}
            </button>
          {/each}
        </div>
      {:else}
        <h3>Mouse mode</h3>
        <div class="seg">
          {#each [false, true] as rel}
            <button
              class={{ on: relative === rel }}
              aria-pressed={relative === rel}
              onclick={() => (relative = rel)}
            >
              {rel ? 'Relative' : 'Absolute'}
            </button>
          {/each}
        </div>
      {/if}
    </section>
    <section>
      <div class="line">
        <h3>Video transport</h3>
        <small>{signal ? fps.toFixed(1) + ' fps' : 'No signal'}</small>
      </div>
      <div class="seg" role="group" aria-label="Transport">
        {#each caps.transports as value}
          <button
            class={{ on: value === transport }}
            aria-pressed={value === transport}
            onclick={() => selectTransport(value)}
          >
            {value === 'direct' ? 'Direct' : 'WebRTC'}
          </button>
        {/each}
      </div>
      {#if caps.has_audio && caps.transports.includes('webrtc')}
        <button onclick={audio} aria-pressed={!muted}>
          <Icon name={muted ? 'muted' : 'audio'} />{muted ? 'Audio via WebRTC' : 'Mute audio'}
        </button>
      {/if}
    </section>
    <div class="navlist">
      {#if !mobile && !layout.visible.keys}<button onclick={openKeys}>
          <Icon name="keys" />Send keys
        </button>{/if}
      {#if !mobile && caps.switch_ports.length && layout.switch === 'hidden'}<button
          onclick={openPorts}
        >
          <Icon name="ports" />Choose port
        </button>{/if}
      <button disabled={!signal} onclick={snapshot}>
        <Icon name="camera" />Save snapshot <span aria-hidden="true" class="trail">PNG</span>
      </button>
      <button onclick={() => (layout.dark = !layout.dark)}>
        <Icon name={layout.dark ? 'light' : 'dark'} />{layout.dark ? 'Light' : 'Dark'} theme
      </button>
      {#if document.fullscreenEnabled}<button onclick={fullscreen}>
          <Icon name={full ? 'shrink' : 'full'} />{full ? 'Exit fullscreen' : 'Fullscreen'}
        </button>{/if}
      {#if !mobile}
        <button onclick={focus}>
          <Icon name="fit" />Focus <span aria-hidden="true" class="trail">Shift+F11</span>
        </button>
        <button onclick={() => (customize = true)}>
          <Icon name="view" />Customize layout <span class="trail"><Icon name="right" /></span>
        </button>
      {/if}
    </div>
  {/if}
</div>

<style>
  .seg button {
    text-transform: capitalize;
  }
  label {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  h3 {
    color: var(--quiet);
    font-weight: 540;
  }
  :global(.mobile) section {
    padding-block: 11px;
    gap: 7px;
  }
</style>
