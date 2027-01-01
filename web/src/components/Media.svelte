<script lang="ts">
  import type { MediaStatus } from '../lib/types'
  import { attachMedia, detachMedia, deleteMedia } from '../lib/api'
  let {
    media,
    blocked,
    run,
    progress,
    upload,
    cancel,
  }: {
    media: MediaStatus
    blocked: boolean
    run: (action: () => Promise<unknown>) => Promise<void>
    progress: number | null
    upload: (file: File) => Promise<string | undefined>
    cancel: () => void
  } = $props()
  let selected = $state('')
  let image = $derived(
    media.images.find((i) => i.name === selected) ??
      media.images.find((i) => i.attached) ??
      media.images[0],
  )
  let attached = $derived(media.attached_image)
  let pending = $state(false)
  function size(bytes: number) {
    if (bytes > 0 && bytes < 2 ** 20) return '<1 MiB'
    return bytes >= 2 ** 30
      ? (bytes / 2 ** 30).toFixed(1) + ' GiB'
      : Math.floor(bytes / 2 ** 20) + ' MiB'
  }
  async function change(action: () => Promise<unknown>) {
    pending = true
    await run(action)
    pending = false
  }
  async function pick(input: HTMLInputElement) {
    const file = input.files?.[0]
    input.value = ''
    if (file) selected = (await upload(file)) ?? selected
  }
</script>

<div class="scroller">
  <section>
    <div class="row">
      <h3>Virtual drive</h3>
      <span class="badge">Read-only</span>
    </div>
    <dl>
      <dt>Attached</dt>
      <dd>{attached ?? 'None'}</dd>
      <dt>Available for upload</dt>
      <dd>{size(Math.max(0, media.free_bytes - media.min_free_bytes))}</dd>
    </dl>
    {#if attached}
      <p class="warn">
        Eject on the target first. Detaching briefly disconnects the keyboard and mouse.
      </p>
      <button class="primary" disabled={pending || blocked} onclick={() => change(detachMedia)}>
        Detach
      </button>
    {/if}
  </section>
  <section>
    <label>
      On the appliance<select
        value={image?.name}
        disabled={!image || pending}
        onchange={(e) => (selected = e.currentTarget.value)}
      >
        {#each media.images as item}<option value={item.name}>
            {item.name} · {size(item.size_bytes)}
          </option>{:else}<option>No images</option>{/each}
      </select>
    </label>
    {#if !attached}
      <p class="warn">Attaching briefly disconnects the target’s keyboard and mouse.</p>
    {/if}
    <div class="row stretch">
      {#if !attached}
        <button
          class="primary"
          disabled={pending || blocked || !image}
          onclick={() => {
            if (image) void change(() => attachMedia(image.name))
          }}
        >
          Attach
        </button>
      {/if}
      <button
        disabled={!image || image.attached || pending}
        onclick={() => {
          if (image && confirm('Delete ' + image.name + '?'))
            void change(() => deleteMedia(image.name))
        }}
      >
        Delete
      </button>
    </div>
  </section>
  <section>
    <h3>Upload local image</h3>
    <input
      aria-label="Upload image"
      type="file"
      accept=".iso,.img"
      disabled={progress !== null || media.upload_in_progress}
      onchange={(e) => pick(e.currentTarget)}
    />
    {#if progress !== null}
      <progress value={progress} max="1" aria-label="Upload progress"></progress>
      <div class="row">
        <small>{Math.round(progress * 100)}%</small><button onclick={cancel}>Cancel</button>
      </div>
    {:else}<small>ISO or IMG</small>{/if}
  </section>
</div>

<style>
  .badge {
    color: var(--green);
    border: 1px solid currentColor;
    font-size: 11px;
    border-radius: 5px;
    padding: 2px 6px;
  }
  progress {
    width: 100%;
  }
</style>
