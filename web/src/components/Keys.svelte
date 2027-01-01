<script lang="ts">
  import { startBiosHold, startPaste } from '../lib/api'
  import Icon, { type IconName } from './Icon.svelte'

  let {
    blocked,
    release,
    run,
    combo,
    mobile,
    quick,
    expand,
  }: {
    blocked: boolean
    release: () => void
    run: (action: () => Promise<unknown>) => Promise<void>
    combo: (keys: string[]) => void
    mobile: boolean
    quick: boolean
    expand: () => void
  } = $props()

  const groups = ['Navigate', 'Special', 'Text', 'Hold'] as const
  type Group = (typeof groups)[number]
  const icons: Record<string, IconName> = {
    ArrowUp: 'upKey',
    ArrowLeft: 'leftKey',
    ArrowDown: 'downKey',
    ArrowRight: 'rightKey',
    Backspace: 'bs',
  }
  let group = $state<Group>('Navigate')
  let sticky = $state<string[]>([])
  let text = $state('')
  let delay = $state(35)
  let bootKey = $state('Esc')
  let seconds = $state(10)
  let starting = $state(false)
  const ascii = $derived(/^[\t\n\r -~]*$/.test(text))
  const textId = $props.id()

  function clear() {
    sticky = []
  }
  $effect(() => {
    if (blocked || quick) clear()
  })

  function select(next: Group) {
    clear()
    group = next
  }
  function more() {
    select('Special')
    expand()
  }
  function toggle(name: string) {
    sticky = sticky.includes(name) ? sticky.filter((key) => key !== name) : [...sticky, name]
  }
  function send(keys: string[]) {
    const chord = [...new Set([...sticky, ...keys])]
    clear()
    combo(chord)
  }
  function releaseAll() {
    clear()
    release()
  }
  async function start() {
    starting = true
    try {
      await run(async () => {
        if (group === 'Text') {
          await startPaste(text, delay)
          text = ''
        } else {
          await startBiosHold(bootKey, seconds)
        }
      })
    } finally {
      starting = false
    }
  }
</script>

<svelte:window onblur={clear} />
<svelte:document onvisibilitychange={() => document.hidden && clear()} />

{#snippet key(name: string, codes?: string[])}
  <button
    class={{
      key: true,
      arrow: name.startsWith('Arrow'),
      enter: name === 'Enter',
      space: name === 'Space',
      tabKey: name === 'Tab',
      backspace: name === 'Backspace',
    }}
    aria-label={name}
    disabled={blocked}
    onclick={() => send(codes ?? [name])}
  >
    {#if icons[name]}
      <Icon name={icons[name]} size={mobile ? 22 : 20} />
    {:else}
      {name}
      {#if name === 'Enter'}<Icon name="enter" />{/if}
    {/if}
  </button>
{/snippet}

{#if quick}
  <div class="quick" role="group" aria-label="Quick keys">
    {#each ['Esc', 'ArrowLeft', 'ArrowUp', 'ArrowDown', 'ArrowRight', 'Enter'] as name}
      {@render key(name)}
    {/each}
    <button class="outline" onclick={more}>More <Icon name="right" size={15} /></button>
    <button class="outline" aria-label="Release all keys" onclick={releaseAll}>Release all</button>
  </div>
{:else}
  <div class={{ deck: true, mobile }}>
    <div class="seg groups" role="group" aria-label="Key groups">
      {#each groups as name}
        <button
          class={{ on: group === name }}
          aria-pressed={group === name}
          aria-label={name}
          onclick={() => select(name)}
        >
          {#if name === 'Navigate'}Nav<span>igate</span>{:else}{name}{/if}
        </button>
      {/each}
    </div>

    {#if group === 'Navigate' || group === 'Special'}
      <div class="keypad">
        {#if group === 'Navigate'}
          <div class="grid nav scroller">
            {#each ['Esc', 'ArrowUp', 'Backspace', 'ArrowLeft', 'ArrowDown', 'ArrowRight', 'Tab', 'Space', 'Enter'] as name}
              {@render key(name)}
            {/each}
          </div>
        {:else}
          <div class="special scroller">
            <h3>Function keys</h3>
            <div class="grid functions">
              {#each Array(12) as _, i}
                {@render key('F' + (i + 1))}
              {/each}
            </div>
            <div class="grid shortcuts">
              {@render key('Ctrl+C', ['Ctrl', 'KeyC'])}
              {@render key('Alt+Tab', ['Alt', 'Tab'])}
              {@render key('Del')}
              {@render key('Super')}
              {@render key('Ctrl+Alt+Del', ['Ctrl', 'Alt', 'Del'])}
              {@render key('Space')}
            </div>
            <h3>Virtual terminals</h3>
            <div class="grid">
              {#each Array(6) as _, i}
                {@render key('TTY' + (i + 1), ['Ctrl', 'Alt', 'F' + (i + 1)])}
              {/each}
            </div>
          </div>
        {/if}
        <div class="grid modifiers" role="group" aria-label="Sticky modifiers">
          {#each ['Ctrl', 'Alt', 'Shift'] as name}
            <button
              class="key"
              disabled={blocked}
              aria-pressed={sticky.includes(name)}
              onclick={() => toggle(name)}
            >
              {name}
            </button>
          {/each}
        </div>
      </div>
      <div class="safety">
        <span role="status" class={{ active: sticky.length > 0 }}>
          {sticky.length ? sticky.join('+') + ' + …' : 'Tap a key to send'}
        </span>
        <button class="outline" onclick={releaseAll}>Release all keys</button>
      </div>
    {:else if group === 'Text'}
      <div class="section scroller entry">
        <label for={textId} class="line">
          <strong>Send text</strong><span class="quiet">US keyboard · ASCII</span>
        </label>
        <textarea
          id={textId}
          aria-label="ASCII text"
          placeholder="Type or paste text"
          autocomplete="off"
          autocapitalize="off"
          spellcheck={false}
          maxlength="16384"
          bind:value={text}
          aria-invalid={!ascii}
          disabled={starting}></textarea>
        <label class="line">
          Key delay
          <select bind:value={delay} disabled={starting}>
            <option value={35}>Normal · 35 ms</option>
            <option value={180}>Slow BIOS · 180 ms</option>
          </select>
        </label>
        <div class="line">
          <small role="status" class={{ warn: !ascii }}>
            {ascii ? text.length + ' / 16384 characters' : 'ASCII only'}
          </small>
          <button class="primary" disabled={blocked || starting || !ascii || !text} onclick={start}>
            Send text
          </button>
        </div>
      </div>
    {:else}
      <div class="section scroller hold">
        <h3>Boot key</h3>
        <div class="seg" role="group" aria-label="Boot key">
          {#each ['Esc', 'F9', 'F10', 'F12', 'Del'] as name}
            <button
              class={{ on: bootKey === name }}
              aria-pressed={bootKey === name}
              onclick={() => (bootKey = name)}
            >
              {name}
            </button>
          {/each}
        </div>
        <h3>Duration</h3>
        <div class="seg" role="group" aria-label="Duration">
          {#each [5, 10, 20, 30, 60] as n}
            <button
              class={{ on: seconds === n }}
              aria-pressed={seconds === n}
              onclick={() => (seconds = n)}
            >
              {n} s
            </button>
          {/each}
        </div>
        <button class="primary" disabled={blocked || starting} onclick={start}>Start hold</button>
      </div>
    {/if}
  </div>
{/if}

<style>
  .quick {
    display: flex;
    justify-content: center;
    gap: 8px;
    padding: 10px 12px;
  }
  .quick button {
    flex: 1;
    min-width: 0;
    max-width: 116px;
    height: 44px;
    padding: 0 3px;
  }
  .quick .outline {
    flex: 1.4;
  }
  .quick .outline:last-child {
    font-size: 12px;
  }
  .deck,
  .keypad {
    display: flex;
    flex-direction: column;
    flex: auto;
    min-height: 0;
  }
  .groups {
    margin: 14px var(--gap) 0;
  }
  .groups button {
    gap: 0;
  }
  .keypad {
    padding: 13px var(--gap) 14px;
    gap: 13px;
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 7px;
  }
  .key {
    padding: 0;
    height: 41px;
    gap: 6px;
    background: var(--kbd);
    border-color: var(--strong);
    border-top-color: var(--kbdtop);
    color: var(--text);
    box-shadow: 0 1px 1px #05081217;
  }
  .arrow {
    background: color-mix(in srgb, var(--kbd), var(--text) 5%);
  }
  .enter {
    font-weight: 600;
  }
  .modifiers {
    flex: none;
  }
  .modifiers .key {
    height: 35px;
    background: var(--raised);
    color: var(--mid);
    box-shadow: none;
  }
  .key:enabled:hover {
    background: color-mix(in srgb, var(--kbd), var(--text) 9%);
  }
  .key:enabled:active,
  .modifiers .key[aria-pressed='true'] {
    color: var(--blue);
    background: var(--bluedeep);
    border-color: var(--blue);
  }
  h3 {
    font:
      550 12px/16px system-ui,
      sans-serif;
    color: var(--quiet);
  }
  .special h3 {
    margin-bottom: 7px;
  }
  .functions {
    grid-template-columns: repeat(4, minmax(0, 1fr));
  }
  .shortcuts {
    grid-template-columns: 1fr 1.15fr 1fr;
    margin-block: 11px;
  }
  .shortcuts .key {
    font-size: 12px;
  }
  .safety {
    display: flex;
    flex: none;
    justify-content: space-between;
    align-items: center;
    padding: 11px var(--gap);
    color: var(--quiet);
    font-size: 12px;
    border-top: 1px solid var(--stroke);
  }
  .safety .active {
    color: var(--blue);
  }
  .safety button {
    color: var(--mid);
    padding: 0 8px;
    font-size: inherit;
    height: 31px;
  }
  .entry {
    grid-template-rows: auto minmax(44px, 125px) auto auto;
    align-content: start;
  }
  .entry strong {
    color: var(--text);
    font-size: 14px;
  }
  .entry select {
    width: auto;
    max-width: 72%;
  }
  .entry textarea {
    height: 100%;
    min-height: 0;
    resize: none;
    font: 14px/1.5 var(--mono);
    caret-color: var(--blue);
    user-select: text;
    -webkit-user-select: text;
  }
  .entry textarea:focus {
    border-color: var(--blue);
  }
  .hold {
    align-content: start;
  }

  /* Measure the space left after any job feedback, including in landscape. */
  .deck.mobile {
    flex: 1;
    container-type: size;
    overflow: auto;
  }
  .mobile .groups {
    margin-top: 15px;
  }
  .mobile .seg {
    padding: 2px;
    gap: 2px;
    border-radius: 10px;
  }
  .mobile .seg button {
    height: 44px;
    padding: 0;
    border-radius: 8px;
  }
  .mobile .groups button:first-child {
    flex: 1.55;
  }
  .mobile .groups button:nth-child(2) {
    flex: 1.45;
  }
  .mobile .keypad {
    flex: 1;
    justify-content: center;
    padding-block: 10px;
    gap: 12px;
  }
  .mobile .nav {
    flex: 1;
    max-height: 235px;
    grid-auto-rows: minmax(44px, 1fr);
    gap: 9px;
  }
  .mobile .nav .key {
    height: auto;
    font-size: 15px;
  }
  .mobile .key {
    border-radius: 9px;
  }
  .mobile .modifiers .key {
    height: 49px;
  }
  .mobile .special {
    flex: 1;
  }
  .mobile .special .key {
    height: 44px;
  }
  .mobile .safety {
    border: 0;
    padding-block: 0 9px;
  }
  .mobile .safety button {
    height: 44px;
    background: var(--chrome);
    border-color: var(--stroke);
    padding-inline: 11px;
  }
  .mobile .entry,
  .mobile .hold {
    flex: 1;
  }

  @container (width < 340px) {
    .mobile .groups span,
    .mobile .enter :global(svg) {
      display: none;
    }
    .mobile .groups button:first-child {
      flex: 1;
    }
    .mobile .shortcuts {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }
  }
  @container (width < 285px) {
    .mobile > * {
      --gap: 10px;
    }
    .mobile .seg button,
    .mobile .entry strong {
      font-size: 12px;
    }
    .mobile .safety,
    .mobile .entry .quiet,
    .mobile .entry small {
      font-size: 11px;
    }
    .mobile .safety button,
    .mobile .entry button {
      padding-inline: 5px;
    }
    .mobile .entry .line {
      gap: 3px;
    }
    .mobile .entry select {
      font-size: 12px;
      padding-inline: 2px;
    }
  }
  @container (height < 380px) {
    .mobile .groups {
      margin-top: 8px;
    }
    .mobile .seg button {
      height: 40px;
    }
    .mobile .keypad {
      padding-block: 6px;
      gap: 6px;
    }
    .mobile .grid {
      gap: 6px;
    }
    .mobile .modifiers .key {
      height: 44px;
    }
    .mobile .safety {
      padding-bottom: 4px;
    }
    .mobile .safety button {
      height: 40px;
    }
    .mobile .section {
      padding-block: 8px;
      gap: 7px;
    }
  }
  @container (height < 310px) {
    .mobile .groups {
      margin-top: 3px;
    }
    .mobile .seg button {
      height: 37px;
    }
    .mobile .keypad {
      padding-block: 4px;
      gap: 5px;
    }
    .mobile .nav {
      grid-template-columns: repeat(4, minmax(0, 1fr));
      max-height: 122px;
      gap: 4px;
    }
    .mobile .nav .key {
      font-size: 12px;
    }
    .mobile .nav .space,
    .mobile .nav .enter :global(svg) {
      display: none;
    }
    .mobile .nav .tabKey {
      grid-area: 1 / 3;
    }
    .mobile .nav .backspace {
      grid-area: 1 / 4;
    }
    .mobile .nav .enter {
      grid-area: 2 / 4;
    }
    .mobile .safety button {
      height: 36px;
    }
    .mobile .section {
      padding-block: 5px;
      gap: 5px;
    }
  }
  @container (height < 230px) {
    .mobile .groups {
      margin-top: 0;
    }
    .mobile .keypad {
      flex: none;
      padding-block: 3px;
      gap: 3px;
    }
    .mobile .nav,
    .mobile .special {
      flex: none;
    }
    .mobile .entry,
    .mobile .hold {
      flex: none;
    }
    .mobile .modifiers .key {
      height: 36px;
    }
    .mobile .safety {
      padding-bottom: 0;
    }
  }
</style>
