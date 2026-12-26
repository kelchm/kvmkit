<script lang="ts">
  import { startPaste, startBiosHold } from '../lib/api'
  let {
    paste,
    blocked,
    sticky,
    toggle,
    combo,
    release,
    run,
  }: {
    paste: boolean
    blocked: boolean
    sticky: string[]
    toggle: (key: string) => void
    combo: (keys: string[]) => void
    release: () => void
    run: (action: () => Promise<unknown>) => Promise<void>
  } = $props()
  const tabs = ['Special keys', 'Paste', 'BIOS hold']
  let tab = $state(0)
  $effect(() => {
    tab = paste ? 1 : 0
  })
  let text = $state(''),
    delay = $state(35),
    key = $state('Esc'),
    seconds = $state(10)
  let ascii = $derived(/^[\t\n\r -~]*$/.test(text))
  let starting = $state(false)
  async function start() {
    starting = true
    await run(async () => {
      if (tab === 1) {
        await startPaste(text, delay)
        text = ''
      } else await startBiosHold(key, seconds)
    })
    starting = false
  }
</script>

<div class="tabs">
  {#each tabs as name, i}<button aria-pressed={tab === i} onclick={() => (tab = i)}>
      {name}
    </button>{/each}
</div>
<div class="scroller">
  {#if tab === 0}
    <section>
      <div class="grid">
        {#each ['Ctrl+Alt+Del', 'Alt+Tab', 'Esc', 'Super', 'Del', 'Tab'] as name}
          <button disabled={blocked} onclick={() => combo(name.split('+'))}>{name}</button>
        {/each}
      </div>
      <h3>Sticky modifiers</h3>
      <div class="grid">
        {#each ['Ctrl', 'Alt', 'Shift'] as name}
          <button disabled={blocked} aria-pressed={sticky.includes(name)} onclick={() => toggle(name)}>
            {name}
          </button>
        {/each}
      </div>
      <p>Applies to the next shortcut.</p>
    </section>
    <section>
      <h3>Function keys</h3>
      <div class="grid six">
        {#each Array(12) as _, i}<button disabled={blocked} onclick={() => combo(['F' + (i + 1)])}>
            F{i + 1}
          </button>{/each}
      </div>
    </section>
    <section>
      <h3>Virtual terminals</h3>
      <div class="grid tty">
        {#each Array(6) as _, i}<button
            disabled={blocked}
            onclick={() => combo(['Ctrl', 'Alt', 'F' + (i + 1)])}
          >
            TTY{i + 1}
          </button>{/each}
      </div>
    </section>
  {:else if tab === 1}
    <section>
      <label>
        ASCII text<textarea
          autocomplete="off"
          autocapitalize="off"
          spellcheck={false}
          maxlength="16384"
          bind:value={text}
          disabled={starting}></textarea>
      </label>
      <div class="row">
        <small>{text.length} / 16384 characters</small>{#if !ascii}<small class="warn">
            ASCII only
          </small>{/if}
      </div>
      <label>
        Key delay<select bind:value={delay}>
          <option value={35}>Normal · 35 ms</option><option value={180}>Slow BIOS · 180 ms</option>
        </select>
      </label>
      <button class="primary" disabled={blocked || starting || !ascii || !text} onclick={start}>
        Send
      </button>
    </section>
  {:else}
    <section>
      <label>
        Boot key<select bind:value={key}>
          {#each ['Esc', 'F9', 'F10', 'F12', 'Del'] as k}<option>{k}</option>{/each}
        </select>
      </label>
      <label>
        Duration<select bind:value={seconds}>
          {#each [5, 10, 20, 30, 60] as n}<option value={n}>{n} s</option>{/each}
        </select>
      </label>
      <button class="primary" disabled={blocked || starting} onclick={start}>Start hold</button>
    </section>
  {/if}
</div>
<section class="release"><button onclick={release}>Release all keys</button></section>

<style>
  .tabs {
    padding: 14px 18px 0;
  }
  .scroller {
    flex: 1;
  }
  .grid {
    display: grid;
    gap: 6px;
    grid-template-columns: repeat(3, minmax(0, 1fr));
  }
  .six {
    grid-template-columns: repeat(6, minmax(0, 1fr));
  }
  .grid button {
    font: 12px var(--mono);
    padding: 0;
  }
  .release {
    border-top: 1px solid var(--line);
  }
  .release button {
    background: var(--active);
    color: var(--accent);
    border-color: var(--border);
  }
  @media (max-height: 660px), (max-width: 679px) {
    .tabs {
      padding-top: 8px;
    }
    section {
      padding: 7px 14px;
      gap: 5px;
    }
    .tty {
      grid-template-columns: repeat(6, minmax(0, 1fr));
    }
    .grid {
      gap: 4px;
    }
    .grid button {
      font-size: 11px;
    }
    p {
      display: none;
    }
  }
</style>
