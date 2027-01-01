<script lang="ts">
  import type { Capabilities, SystemStatus } from '../lib/types'
  import { configureVideo, forceIdr, setEdid, simulateSignal, reconnectUsb } from '../lib/api'
  let {
    caps,
    status,
    usb,
    run,
    blocked,
  }: {
    caps: Capabilities
    status: SystemStatus
    usb: boolean
    run: (action: () => Promise<unknown>) => Promise<void>
    blocked: boolean
  } = $props()
  let video = $derived(status.video)
</script>

<div class="scroller">
  {#if !usb}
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
      <button disabled={!video.signal} onclick={() => run(forceIdr)}>Request keyframe</button>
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
              {#each ['auto', '1080p60', '720p60', '1024x768'] as mode}<option>
                  {mode}
                </option>{/each}
            </select>
          </label>
        {/if}
        {#if caps.mock_mode}<button onclick={() => run(() => simulateSignal(!video.signal))}>
            {video.signal ? 'Simulate signal loss' : 'Restore signal'}
          </button>{/if}
      </section>
    {/if}
  {:else}
    <section>
      <h3>USB gadget</h3>
      <dl>
        <dt>Class</dt>
        <dd>{status.media.usb_class}</dd>
        <dt>Controller</dt>
        <dd>{status.hid.udc_state}</dd>
      </dl>
      {#if caps.has_usb_reconnect}
        <p>The target will briefly lose its keyboard, mouse and any attached drive.</p>
        <button disabled={blocked} onclick={() => run(reconnectUsb)}>Reconnect USB</button>
      {/if}
    </section>
  {/if}
</div>
