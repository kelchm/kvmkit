<script lang="ts">
  import { login, ApiError } from '../lib/api'
  import type { SessionInfo } from '../lib/types'
  import Icon from './Icon.svelte'
  let { session, signedIn }: { session: SessionInfo; signedIn: (s: SessionInfo) => void } = $props()
  let password = $state(''),
    code = $state(''),
    error = $state('')
  let busy = $state(false),
    needsCode = $state(false)
  async function submit(event: SubmitEvent) {
    event.preventDefault()
    if (busy) return
    busy = true
    error = ''
    try {
      signedIn(await login(password, code || undefined))
    } catch (e) {
      if (e instanceof ApiError && e.code === 'totp_required') needsCode = true
      else password = ''
      error = e instanceof ApiError ? e.message : 'Unable to connect'
      code = ''
    } finally {
      busy = false
    }
  }
</script>

<div class="center">
  <form class="card" onsubmit={submit}>
    <h1><Icon name="system" size={27} />kvmkit</h1>
    {#if !session.configured}
      <h2>Password required</h2>
      <p>Run <code>kvmkitctl auth set-password</code> on the appliance.</p>
    {:else}
      <label>
        Password<input type="password" required autocomplete="current-password" bind:value={password} />
      </label>
      {#if needsCode || session.totp_required}
        <label>
          6-digit code<input
            required
            inputmode="numeric"
            pattern="[0-9]{6}"
            maxlength="6"
            autocomplete="one-time-code"
            bind:value={code}
          />
        </label>
      {/if}
      {#if error}<p role="alert">{error}</p>{/if}
      <button class="primary" disabled={busy}>Sign in</button>
    {/if}
  </form>
</div>

<style>
  h1 {
    display: flex;
    align-items: center;
    gap: 10px;
    font-size: 21px;
    font-weight: 600;
    letter-spacing: -0.6px;
  }
  h1 :global(svg) {
    color: var(--accent);
  }
  input,
  button {
    height: 40px;
  }
  [role='alert'] {
    color: var(--amber);
  }
</style>
