<script lang="ts">
  import { onMount } from 'svelte'
  import { api, type Settings } from '../../api/client'
  import { copyToClipboard } from '../../shared/lib/clipboard'
  import Button from '../../shared/ui/Button.svelte'
  import Modal from '../../shared/ui/Modal.svelte'
  import Toggle from '../../shared/ui/Toggle.svelte'

  interface Props {
    settings?: Settings
    headroomEnabled?: boolean
    patchSetting: (patch: Partial<Settings>) => Promise<void>
  }

  let { settings = {}, headroomEnabled = $bindable(false), patchSetting }: Props = $props()

  // Headroom owns its engine/URL/timeout settings; the parent keeps the
  // enable switch the recommended preset also writes, as a bindable prop.
  // Extras (code-aware/Kompress) have no backend and no UI surface.
  $effect(() => {
    const s = settings
    if (!s) return
    if (s.headroomEngine === 'external') headroomEngine = 'external'
    else if (s.headroomEngine === 'builtin') headroomEngine = 'builtin'
    if (typeof s.headroomUrl === 'string' && s.headroomUrl) headroomUrl = s.headroomUrl
    if (typeof s.headroomTimeoutMs === 'number' && s.headroomTimeoutMs > 0) {
      headroomTimeoutMs = s.headroomTimeoutMs
    }
  })

  onMount(() => {
    refreshHeadroomStatus()
  })

  // Built-in compresses in-process; external needs a proxy.
  let headroomEngine = $state<'builtin' | 'external'>('builtin')
  let headroomUrl = $state('http://localhost:8787')
  let headroomTimeoutMs = $state(3000)
  let headroomStatus = $state<{
    installed: boolean
    running: boolean
    python: string | null
    loading: boolean
    localUrl?: boolean
    canStart?: boolean
    managedPid?: number | null
    path?: string | null
    version?: string | null
    engine?: 'builtin' | 'external'
  }>({
    installed: false,
    running: false,
    python: null,
    loading: true,
  })

  let isHeadroomModalOpen = $state(false)

  let copiedInstallCmd = $state(false)

  let headroomRunning = $derived(!!headroomStatus.running)
  // The status answers "is compression running", not "is a process running".
  // The built-in engine has no process, so a proxy-derived label read
  // "Not installed" on an instance that was compressing every request — the
  // opposite of the truth. The engine decides the wording, and the process
  // state only matters for the external engine that has one.
  //
  // The toggle gates the whole thing: this row renders whether or not
  // compression is switched on, so a built-in engine with the toggle off must
  // not read "Active" — nothing is being compressed on that request path.
  let headroomActive = $derived(
    headroomEnabled && (headroomEngine === 'builtin' || headroomRunning)
  )
  let headroomStatusLabel = $derived(
    headroomStatus.loading
      ? 'Checking…'
      : headroomActive
        ? 'Active'
        : headroomEngine === 'builtin'
          ? 'Built-in ready'
          : headroomRunning
            ? 'Proxy reachable'
            : 'Proxy not reachable'
  )

  async function handleToggleHeadroom(value: boolean) {
    const nextUrl = headroomUrl.trim() || 'http://localhost:8787'
    headroomUrl = nextUrl
    headroomEnabled = value
    // The engine is written with the toggle so the two never disagree.
    await patchSetting({
      headroomEnabled: value,
      headroomUrl: nextUrl,
      headroomEngine: headroomEngine,
    })
  }
  async function handleHeadroomEngineChange(value: 'builtin' | 'external') {
    headroomEngine = value
    await patchSetting({ headroomEngine: value })
    refreshHeadroomStatus()
  }

  async function handleHeadroomUrlBlur() {
    const next = headroomUrl.trim() || 'http://localhost:8787'
    headroomUrl = next
    await patchSetting({ headroomUrl: next })
    refreshHeadroomStatus()
  }

  async function handleHeadroomTimeoutBlur() {
    const raw = Math.round(Number(headroomTimeoutMs))
    const next = Number.isFinite(raw) && raw > 0 ? raw : 3000
    headroomTimeoutMs = next
    await patchSetting({ headroomTimeoutMs: next })
  }

  async function refreshHeadroomStatus() {
    headroomStatus = { ...headroomStatus, loading: true }
    try {
      const data = await api.getHeadroomStatus()
      headroomStatus = {
        installed: !!data.installed,
        running: !!data.running,
        python: data.python ?? null,
        loading: false,
        localUrl: data.localUrl,
        canStart: data.canStart,
        managedPid: data.managedPid,
        path: data.path,
        version: data.version,
        engine: data.engine === 'builtin' ? 'builtin' : 'external',
      }
    } catch {
      headroomStatus = {
        installed: false,
        running: false,
        python: null,
        loading: false,
      }
    }
  }

  function copyInstallCommand() {
    copyToClipboard('pip install "headroom-ai[proxy]"')
    copiedInstallCmd = true
    setTimeout(() => (copiedInstallCmd = false), 2000)
  }
</script>

<!-- Compress context (Headroom) -->
<div class="py-3 border-t border-border">
  <div class="flex items-center justify-between gap-3">
    <div class="flex min-w-0 flex-wrap items-center gap-2">
      <p class="font-medium">
        Compress context{' '}
        <a
          href="https://github.com/chopratejas/headroom"
          target="_blank"
          rel="noreferrer"
          class="text-xs font-normal text-primary underline hover:opacity-80"
        >
          (Headroom)
        </a>
      </p>
      <span
        class="text-xs px-2 py-0.5 rounded {headroomActive
          ? 'bg-success/15 text-success'
          : 'bg-warning/15 text-warning'}"
      >
        {headroomStatusLabel}
      </span>
      <button
        type="button"
        onclick={() => (isHeadroomModalOpen = true)}
        class="text-xs text-primary underline hover:opacity-80 cursor-pointer"
      >
        {headroomActive ? 'Manage' : 'Setup'}
      </button>
    </div>
    <div class="flex shrink-0 items-center gap-2">
      <Toggle checked={headroomEnabled} onChange={() => handleToggleHeadroom(!headroomEnabled)} />
    </div>
  </div>
  <p class="text-sm text-text-muted mt-1">
    Built-in compresses large tool results only, in-process. External sends the request to a
    Headroom proxy's /v1/compress before routing.
  </p>
</div>

<!-- MODAL: Headroom Setup & Configuration -->
<Modal
  isOpen={isHeadroomModalOpen}
  title={headroomRunning ? 'Headroom' : 'Setup Headroom'}
  onClose={() => (isHeadroomModalOpen = false)}
>
  <div class="flex flex-col gap-3">
    <div class="flex items-center justify-between text-sm">
      <span>Status</span>
      <span class={headroomActive ? 'text-success font-medium' : 'text-warning font-medium'}>
        {headroomStatusLabel}
      </span>
    </div>

    {#if headroomEngine === 'external' && headroomRunning}
      <a
        href="/api/headroom/proxy/dashboard"
        target="_blank"
        rel="noreferrer"
        class="w-full rounded border border-border px-3.5 py-2 text-center text-sm hover:bg-surface-2 transition-colors text-text-main block font-medium"
      >
        Open Headroom Dashboard
      </a>
    {/if}

    <div class="flex flex-col gap-1">
      <p class="text-sm font-medium">Compression engine</p>
      <div class="flex gap-2" role="group" aria-label="Compression engine">
        <button
          type="button"
          onclick={() => handleHeadroomEngineChange('builtin')}
          aria-pressed={headroomEngine === 'builtin'}
          class="flex-1 px-3 py-2 rounded-lg border text-sm text-left transition-colors cursor-pointer {headroomEngine ===
          'builtin'
            ? 'border-primary bg-primary/10 text-text-main'
            : 'border-border bg-surface-2 text-text-muted hover:bg-surface-3'}"
        >
          <span class="font-medium block">Built-in</span>
          <span class="text-xs text-text-muted">In-process, no proxy needed</span>
        </button>
        <button
          type="button"
          onclick={() => handleHeadroomEngineChange('external')}
          aria-pressed={headroomEngine === 'external'}
          class="flex-1 px-3 py-2 rounded-lg border text-sm text-left transition-colors cursor-pointer {headroomEngine ===
          'external'
            ? 'border-primary bg-primary/10 text-text-main'
            : 'border-border bg-surface-2 text-text-muted hover:bg-surface-3'}"
        >
          <span class="font-medium block">External proxy</span>
          <span class="text-xs text-text-muted">Needs headroom-ai + URL</span>
        </button>
      </div>
      <p class="text-xs text-text-muted">
        Built-in compresses large tool results only (never prompts or file reads), in-process — no
        proxy URL or timeout to set. External must be running at its proxy URL (9router-rs does not
        start or manage it).
      </p>
    </div>
    {#if headroomEngine === 'external'}
      <div class="flex flex-col gap-1">
        <p class="text-sm font-medium">Proxy URL</p>
        <input
          type="text"
          bind:value={headroomUrl}
          onblur={handleHeadroomUrlBlur}
          placeholder="http://localhost:8787"
          class="w-full px-3 py-2 rounded-lg bg-surface-2 border border-border font-mono text-sm focus:outline-none focus:ring-1 focus:ring-primary text-text-main"
        />
        <p class="text-xs text-text-muted">
          A proxy you run yourself, e.g. http://localhost:8787 or a Docker sidecar like
          http://headroom:8787.
        </p>
      </div>

      <div class="flex flex-col gap-1">
        <p class="text-sm font-medium">Timeout (ms)</p>
        <input
          type="number"
          bind:value={headroomTimeoutMs}
          onblur={handleHeadroomTimeoutBlur}
          placeholder="3000"
          class="w-full px-3 py-2 rounded-lg bg-surface-2 border border-border font-mono text-sm focus:outline-none focus:ring-1 focus:ring-primary text-text-main"
        />
        <p class="text-xs text-text-muted">
          Proxy request timeout in milliseconds. Defaults to 3000 ms.
        </p>
      </div>
    {/if}

    {#if headroomEngine === 'builtin'}
      <p class="text-sm text-success">
        Built-in engine runs in-process and compresses large tool results only — enable the token
        saver to use it.
      </p>
    {:else if headroomRunning}
      <p class="text-sm text-success">
        Headroom proxy is reachable. You can enable the token saver.
      </p>
    {:else}
      <div class="flex flex-col gap-1">
        <p class="text-sm text-warning">
          Proxy not reachable. Install and run it yourself — 9router-rs does not start or manage the
          process (start/stop are 501):
        </p>
        <div class="flex items-center gap-2">
          <pre
            class="flex-1 rounded bg-black/5 dark:bg-white/5 p-2 text-xs font-mono overflow-x-auto text-text-main"
            >{'pip install "headroom-ai[proxy]"'}</pre>
          <Button size="sm" variant="ghost" onclick={copyInstallCommand}>
            {copiedInstallCmd ? 'Copied' : 'Copy'}
          </Button>
        </div>
      </div>
    {/if}

    <div class="flex gap-2 pt-2">
      <Button onclick={() => refreshHeadroomStatus()} variant="ghost" fullWidth>Recheck</Button>
      <Button onclick={() => (isHeadroomModalOpen = false)} fullWidth>Done</Button>
    </div>
  </div>
</Modal>
