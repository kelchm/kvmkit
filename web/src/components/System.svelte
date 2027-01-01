<script lang="ts">
  import type { SystemStatus } from '../lib/types'
  import mark from '../../console.svg'
  let { status }: { status: SystemStatus } = $props()
  let os = $derived(status.os)
  let legacy = $derived(os.kvmkit_version == null)
  let build = $derived(legacy ? os.build_id : os.nixos_build_id)
</script>

<div class="scroller">
  <section>
    <h3><img src={mark} width="20" height="20" alt="" />{status.appliance_name}</h3>
    <dl>
      <dt>Board</dt>
      <dd class="truncate" title={status.board_id}>{status.board_id}</dd>
      <dt>kvmkit</dt>
      <dd class="truncate" title={os.kvmkit_version}>{os.kvmkit_version ?? '—'}</dd>
      <dt>Image ID</dt>
      <dd class="truncate" title={os.image_id}>{os.image_id ?? '—'}</dd>
      <dt>{legacy ? 'OS build' : 'NixOS build'}</dt>
      <dd class="truncate" title={build}>{build ?? '—'}</dd>
      <dt>Kernel</dt>
      <dd class="truncate" title={os.kernel_release}>{os.kernel_release}</dd>
      <dt>Boot slot</dt>
      <dd>
        {os.active_slot}
        <span class={{ good: os.committed }}>{os.committed ? 'Committed' : 'Uncommitted'}</span>
      </dd>
      <dt>dm-verity</dt>
      <dd>{os.dm_verity}</dd>
      <dt>SoC</dt>
      <dd>{os.soc_temp_mc === null ? '—' : (os.soc_temp_mc / 1000).toFixed(1) + ' °C'}</dd>
      <dt>RAM</dt>
      <dd>{os.mem_used_mib} / {os.mem_total_mib} MiB</dd>
      <dt>TLS expiry</dt>
      <dd class="truncate" title={os.tls_expiry_rfc3339}>{os.tls_expiry_rfc3339 ?? '—'}</dd>
    </dl>
  </section>
  <section>
    <h3>Recent activity</h3>
    {#each status.audit_log as entry}
      <div class="log">
        <time datetime={entry.timestamp_rfc3339} title={entry.timestamp_rfc3339}>
          {new Date(entry.timestamp_rfc3339).toLocaleString()}
        </time>{entry.event}
      </div>
    {/each}
  </section>
</div>

<style>
  h3 {
    display: flex;
    align-items: center;
    gap: 8px;
    overflow-wrap: anywhere;
  }
  dl {
    grid-template-columns: 6.5em minmax(0, 1fr);
    row-gap: 8px;
  }
  .truncate {
    -webkit-user-select: all;
    user-select: all;
  }
  span {
    padding: 1px 5px;
    border: 1px solid var(--strong);
    border-radius: 4px;
  }
  .log {
    overflow-wrap: anywhere;
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 10px;
    font-size: 12px;
  }
  time {
    color: var(--quiet);
    font: 11px/1.6 var(--mono);
  }
</style>
