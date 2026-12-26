<script lang="ts">
  import type { Capabilities, SystemStatus } from '../lib/types'
  import { configureVideo, forceIdr, setEdid, simulateSignal, reconnectUsb } from '../lib/api'
  import { resetLayout, shortcuts, shortcutKeys, type Layout } from '../lib/layout-prefs'
  let {
    caps,
    status,
    layout = $bindable(),
    customize = $bindable(),
    focus,
    run,
    blocked,
  }: {
    caps: Capabilities
    status: SystemStatus
    layout: Layout
    customize: boolean
    focus: () => void
    run: (action: () => Promise<unknown>) => Promise<void>
    blocked: boolean
  } = $props()
  let video = $derived(status.video)
</script>

<div class="tabs pages">
  <button aria-pressed={!customize} onclick={() => (customize = false)}>Display</button>
  <button aria-pressed={customize} onclick={() => (customize = true)}>Layout</button>
</div>
<div class="scroller">
  {#if customize}
    <section>
      {#if caps.switch_ports.length}
        <h3>Port switcher</h3>
        <div class="tabs">
          {#each ['dropdown', 'bar', 'hidden'] as const as mode}
            <button aria-pressed={layout.switch === mode} onclick={() => (layout.switch = mode)}>
              {mode}
            </button>
          {/each}
        </div>
      {/if}
      <h3>Bottom toolbar</h3>
      <div class="tabs">
        {#each ['standard', 'minimal', 'hidden'] as const as mode}
          <button aria-pressed={layout.status === mode} onclick={() => (layout.status = mode)}>
            {mode}
          </button>
        {/each}
      </div>
    </section>
    <section>
      <div class="row">
        <h3>Shortcuts</h3>
        <button onclick={() => (layout = resetLayout())}>Reset</button>
      </div>
      <div class="checks">
        {#each shortcutKeys as name}
          {#if (name !== 'media' || caps.has_virtual_media) && (name !== 'audio' || caps.has_audio)}
            <label><input type="checkbox" bind:checked={layout.visible[name]} />{shortcuts[name]}</label>
          {/if}
        {/each}
      </div>
    </section>
    <section>
      <div class="row stretch">
        <button onclick={focus}>Focus</button>
        <button onclick={() => (layout.dark = !layout.dark)}>
          {layout.dark ? 'Light' : 'Dark'} theme
        </button>
      </div>
    </section>
  {:else}
    <section>
      <h3>Video</h3>
      <label>
        Bitrate cap<select
          value={video.bitrate_cap_kbps}
          onchange={(e) => {
            const bitrate_cap_kbps = Number(e.currentTarget.value)
            void run(() => configureVideo({ bitrate_cap_kbps }))
          }}
        >
          {#each [0, 8000, 4000, 2000] as cap}<option value={cap}>
              {cap ? cap / 1000 + ' Mbps' : 'Auto'}
            </option>{/each}
        </select>
      </label>
      <button onclick={() => run(forceIdr)}>Force IDR</button>
    </section>
    {#if caps.has_edid || caps.mock_mode}
      <section>
        {#if caps.has_edid}
          <label>
            EDID mode<select
              value={video.edid_mode}
              onchange={(e) => {
                const value = e.currentTarget.value
                void run(() => setEdid(value))
              }}
            >
              {#each ['auto', '1080p60', '720p60', '1024x768'] as mode}<option>{mode}</option>{/each}
            </select>
          </label>
        {/if}
        {#if caps.mock_mode}<button onclick={() => run(() => simulateSignal(!video.signal))}>
            {video.signal ? 'Simulate signal loss' : 'Restore signal'}
          </button>{/if}
      </section>
    {/if}
    <section>
      <h3>USB gadget</h3>
      <dl>
        <dt>Class</dt>
        <dd>{status.media.usb_class}</dd>
        <dt>Controller</dt>
        <dd>{status.hid.udc_state}</dd>
      </dl>
      {#if caps.has_usb_reconnect}
        <p>Re-enumeration briefly disconnects USB devices.</p>
        <button disabled={blocked} onclick={() => run(reconnectUsb)}>Re-enumerate USB</button>
      {/if}
    </section>
  {/if}
</div>

<style>
  .pages {
    padding: 14px 18px 0;
  }
  .tabs button {
    text-transform: capitalize;
  }
  .checks {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 6px;
  }
  .checks label {
    display: flex;
    align-items: center;
    gap: 7px;
    min-height: 24px;
  }
  input {
    width: 15px;
    height: 15px;
    margin: 0;
  }
</style>
