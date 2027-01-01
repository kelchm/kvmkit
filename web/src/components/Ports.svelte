<script lang="ts">
  import type { Capabilities, SwitchState } from '../lib/types'
  import { evidence } from '../lib/switch-evidence'
  let {
    caps,
    sw,
    blocked,
    request,
  }: {
    caps: Capabilities
    sw: SwitchState
    blocked: boolean
    request: (n: number) => void
  } = $props()
  let result = $derived(evidence(sw.evidence, caps.switch_has_readback, sw.last_requested_port))
  let port = $derived(sw.pending_port ?? sw.last_requested_port)
</script>

<div class="scroller">
  <div class={{ summary: true, warn: result.warning }}>
    <div class="row">
      <strong>
        {port === null
          ? 'Choose port'
          : (sw.pending_port !== null ? 'Requesting ' : 'Requested ') + port}
      </strong><span>{result.label}</span>
    </div>
    {#if sw.detail}<p>{sw.detail}</p>{/if}
    <p>{result.explanation} Verify the host on screen before typing.</p>
  </div>
  <div class="navlist">
    {#each caps.switch_ports as p}
      <button
        class={{ port: true, last: p.port === sw.last_requested_port }}
        disabled={blocked}
        onclick={() => request(p.port)}
        aria-label={p.port === sw.last_requested_port
          ? 'Send port ' + p.port + ' again · ' + p.name
          : 'Request port ' + p.port + ' · ' + p.name}
      >
        <span class="portid">{p.port}</span>
        <span>
          {p.name}{#if p.port === sw.last_requested_port}<small>Send port {p.port} again</small>{/if}
        </span>
      </button>
    {/each}
  </div>
</div>

<style>
  .summary {
    padding: 13px var(--gap);
    background: var(--raised);
    font-size: 13px;
  }
  .summary p {
    margin-top: 5px;
  }
  .summary.warn p {
    color: inherit;
  }
  .port {
    min-height: 44px;
  }
  .port span:last-child {
    min-width: 0;
    line-height: 1.4;
  }
  .last {
    background: var(--raised);
  }
  .last small {
    display: block;
    color: var(--blue);
  }
</style>
