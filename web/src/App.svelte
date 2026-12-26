<script lang="ts">
  import { onMount } from 'svelte'
  import { getSession, getCapabilities, getStatus } from './lib/api'
  import type { Capabilities, SessionInfo, SystemStatus } from './lib/types'
  import { readLayout, saveLayout } from './lib/layout-prefs'
  import LoginView from './components/LoginView.svelte'
  import Console from './components/Console.svelte'

  let layout = $state(readLayout())
  let session = $state<SessionInfo>()
  let data = $state<{ caps: Capabilities; status: SystemStatus }>()
  let error = $state(false)
  $effect(() => {
    document.documentElement.dataset.theme = layout.dark ? 'dark' : 'light'
    saveLayout(layout)
  })
  async function load(info?: SessionInfo) {
    data = undefined
    error = false
    try {
      session = info ?? (await getSession())
      if (session.authenticated) {
        const [caps, status] = await Promise.all([getCapabilities(), getStatus()])
        data = { caps, status }
      }
    } catch {
      error = true
    }
  }
  onMount(() => {
    void load()
  })
</script>

{#if error}
  <div class="center">
    <div class="card">
      <h2>Console unavailable</h2>
      <button class="primary" onclick={() => load()}>Retry</button>
    </div>
  </div>
{:else if data}
  <Console caps={data.caps} initial={data.status} bind:layout signedOut={() => load()} />
{:else if session && !session.authenticated}
  <LoginView {session} signedIn={load} />
{:else}
  <div class="center">Connecting…</div>
{/if}
