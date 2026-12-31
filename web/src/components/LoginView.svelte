<script lang="ts">
  import { onMount, tick } from 'svelte'
  import { login, ApiError } from '../lib/api'
  import type { SessionInfo } from '../lib/types'
  import Icon from './Icon.svelte'
  let { session, signedIn }: { session: SessionInfo; signedIn: (s: SessionInfo) => void } = $props()
  let password = $state<HTMLInputElement>()!
  let code = $state<HTMLInputElement>()
  let error = $state('')
  let busy = $state(false),
    needsCode = $state(false)

  onMount(() => password?.focus())

  async function submit(event: SubmitEvent) {
    event.preventDefault()
    if (busy) return
    busy = true
    error = ''
    try {
      // Autofill can change the DOM without dispatching an input event.
      signedIn(await login(password.value, code?.value || undefined))
    } catch (e) {
      const challenge = e instanceof ApiError && e.code === 'totp_required'
      if (challenge) needsCode = true
      else password.value = ''
      if (code) code.value = ''
      error = e instanceof ApiError ? e.message : 'Unable to connect'
      await tick()
      if (challenge) code?.focus()
      else password.focus()
    } finally {
      busy = false
    }
  }
</script>

<div class="center">
  <div class="card">
    <h1><Icon name="system" size={27} />kvmkit</h1>
    {#if !session.configured}
      <h2>Password required</h2>
      <p>Run <code>kvmkitctl auth set-password</code> on the appliance.</p>
    {:else}
      <form id="login" method="post" action="/api/auth/login" onsubmit={submit}>
        <label>
          Username
          <input id="username" name="username" autocomplete="username" value="admin" readonly />
        </label>
        <label>
          Password
          <input
            id="password"
            name="password"
            type="password"
            required
            autocomplete="current-password"
            bind:this={password}
          />
        </label>
        <p role="alert">{error}</p>
        <div class="actions">
          {#if needsCode || session.totp_required}
            <label>
              6-digit code
              <input
                id="totp_code"
                name="totp_code"
                required
                inputmode="numeric"
                pattern={'[0-9]{6}'}
                maxlength="6"
                autocomplete="one-time-code"
                bind:this={code}
              />
            </label>
          {/if}
          <button type="submit" class="primary" disabled={busy}>Sign in</button>
        </div>
      </form>
    {/if}
  </div>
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
  input[readonly] {
    color: var(--second);
    background: var(--panel);
  }
  form > label + label {
    margin-top: 16px;
  }
  [role='alert'] {
    min-height: 1lh;
    margin: 8px 0;
    color: var(--amber);
  }
  .actions {
    display: flex;
    gap: 16px;
  }
  .actions label {
    display: flex;
    align-items: center;
    white-space: nowrap;
    min-width: 0;
  }
  button {
    margin-left: auto;
    min-width: 96px;
  }
  @media (max-width: 359px) {
    .card {
      padding-inline: 16px;
    }
    button {
      min-width: 72px;
    }
  }
</style>
