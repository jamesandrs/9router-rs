<script lang="ts">
  import { onDestroy } from 'svelte'
  import { api, type APIKey, type ModelCaps, type ModelInventoryProvider } from '../../api/client'
  import {
    buildModelGroups,
    filterModelGroups,
    redactHeaders,
    thinkingLabel,
    thinkingOptions,
    type PlaygroundExchange,
    type PlaygroundModelOption,
  } from './playground'
  import Button from '../../shared/ui/Button.svelte'
  import { renderMarkdown, type SafeHtml } from '../../shared/lib/markdown'
  import MarkdownHtml from '../../shared/ui/MarkdownHtml.svelte'

  /**
   * The Playground: a conversation with any model the gateway routes, from the
   * dashboard session, through the engine's own dispatch.
   *
   * The turn reaches the gateway the way a client's does (the same
   * `HandleChatCompletions` path the Gemini surface takes), so routing, combo
   * fallback, personas, the limiter and usage accounting are production code
   * rather than a parallel implementation that can drift.
   *
   * `keyId` scopes every turn: the usage rows are attributed to that key, its
   * budget is spent, and its model allowlist is enforced by the gate the public
   * lane uses. No key is the global scope — a keyless caller, billed to nothing.
   *
   * The conversation lives in this component's state and nowhere else. It is
   * deliberately not persisted: no localStorage, no sessionStorage, no rows.
   * Reloading the page starts a fresh conversation, and the only thing a turn
   * writes on the server is the usage row its own attribution requires.
   */

  interface Props {
    classes?: string
  }

  interface Turn {
    role: 'user' | 'assistant'
    content: string
    /** The rendered markdown of an assistant turn, kept beside the source. */
    html?: SafeHtml
    reasoning?: string
    /** Set on an assistant turn while its stream is still arriving. */
    pending?: boolean
    /** Set when the turn failed or was stopped, so the card says which. */
    note?: string
    ms?: number
    model?: string
    /** Effort level sent with this turn, when one was chosen. */
    effort?: string
    messageCount?: number
    /** Request/response headers of this turn, credentials already masked. */
    exchange?: PlaygroundExchange
    tokens?: number | null
    finish?: string
  }

  /**
   * How an assistant reply is shown: as the model wrote it, or as the
   * markdown it wrote it in.
   *
   * Markdown is the default because a model answer is markdown in practice,
   * and the raw asterisks and backticks are noise. Raw stays one click away
   * because rendering is lossy: the exact text is what goes back to the model
   * on the next turn and what the operator copies.
   */
  type ReplyView = 'markdown' | 'raw'

  /** The two ways a reply can be read, in the order they are offered. */
  const REPLY_VIEWS: { value: ReplyView; label: string }[] = [
    { value: 'markdown', label: 'Markdown' },
    { value: 'raw', label: 'Raw' },
  ]

  let { classes = '' }: Props = $props()

  let modelId = $state('')
  let selected = $state<PlaygroundModelOption | null>(null)
  let pickerOpen = $state(false)
  let pickerQuery = $state('')
  /** Chosen effort level; '' is auto (nothing sent). */
  let thinking = $state('')
  let keyId = $state('')
  let prompt = $state('')
  let turns = $state<Turn[]>([])
  let replyView = $state<ReplyView>('markdown')
  let streaming = $state(false)
  let error = $state('')
  let controller: AbortController | null = null
  onDestroy(() => controller?.abort())
  let logEl: HTMLDivElement | null = $state(null)

  let keys = $state<APIKey[]>([])
  let keysLoaded = $state(false)
  let catalog = $state<string[]>([])
  let catalogLoaded = $state(false)
  let inventory = $state<ModelInventoryProvider[]>([])
  let groupsLoaded = $state(false)
  /** Caps per provider id; null = fetched and unknown (404 / failure). */
  let capsByProvider = $state<Record<string, Record<string, ModelCaps> | null>>({})
  const capsRequested = new Set<string>()

  $effect(() => {
    // Loaded flag, not keys.length: an empty key list is a valid
    // answer, and reassigning [] retriggered this effect forever
    // (GET /api/keys every ~11ms, Harry 2026-12-29).
    if (keysLoaded) return
    keysLoaded = true
    api.getApiKeys().then(
      (list) => (keys = Array.isArray(list) ? list : []),
      () => (keys = [])
    )
  })
  $effect(() => {
    if (catalogLoaded) return
    catalogLoaded = true
    // Inventory groups the picker by provider; the flat catalog merges
    // underneath for providers the inventory does not list. Either one
    // failing leaves the other standing.
    void Promise.all([
      api.getModelInventory().then(
        (res) => (inventory = Array.isArray(res.providers) ? res.providers : []),
        () => (inventory = [])
      ),
      api.getJailbreakModelCatalog().then(
        (res) => (catalog = Array.isArray(res.models) ? res.models : []),
        () => (catalog = [])
      ),
    ]).finally(() => (groupsLoaded = true))
  })

  let modelGroups = $derived(buildModelGroups(inventory, catalog))
  let filteredGroups = $derived(filterModelGroups(modelGroups, pickerQuery))
  let modelCount = $derived(modelGroups.reduce((n, g) => n + g.models.length, 0))

  // Caps for the selected model's provider, fetched once per provider:
  // they carry the thinking levels the effort control offers. Combos
  // have no single provider, so their levels stay honestly unknown.
  $effect(() => {
    const providerId = selected?.providerId
    if (!providerId || providerId === 'combos' || capsRequested.has(providerId)) return
    capsRequested.add(providerId)
    api.getModelCaps(providerId).then(
      (res) => (capsByProvider = { ...capsByProvider, [providerId]: res.caps || {} }),
      () => (capsByProvider = { ...capsByProvider, [providerId]: null })
    )
  })

  let providerCaps = $derived(
    selected ? (capsByProvider[selected.providerId] ?? undefined) : undefined
  )
  let selectedCaps = $derived.by(() => {
    if (!selected || !providerCaps) return undefined
    for (const key of selected.capsKeys) {
      if (providerCaps[key]) return providerCaps[key]
    }
    return undefined
  })
  let thinkingOpts = $derived(thinkingOptions(selectedCaps, providerCaps))
  let capsPending = $derived(
    !!selected && selected.providerId !== 'combos' && !(selected.providerId in capsByProvider)
  )
  /** A level the current model does not offer falls back to auto. */
  let effectiveThinking = $derived(thinkingOpts.levels.includes(thinking) ? thinking : '')

  function selectModel(option: PlaygroundModelOption): void {
    selected = option
    modelId = option.value
    thinking = ''
    pickerOpen = false
    pickerQuery = ''
  }

  /** A typed id the picker does not list: still sendable, caps by prefix. */
  function selectTypedModel(): void {
    const id = pickerQuery.trim()
    if (!id) return
    const prefix = id.includes('/') ? id.slice(0, id.indexOf('/')) : ''
    selectModel({
      value: id,
      label: id,
      providerId: prefix,
      providerLabel: prefix || 'Custom',
      capsKeys: [id, ...(prefix ? [id.slice(prefix.length + 1)] : [])],
    })
  }

  // Keep the newest turn in view as it streams. Reading `turns` here makes the
  // effect re-run on every delta, which is exactly when the log grows.
  $effect(() => {
    void turns.length
    void turns[turns.length - 1]?.content
    const el = logEl
    if (el) el.scrollTop = el.scrollHeight
  })

  function message(e: unknown): string {
    return e instanceof Error ? e.message : String(e)
  }

  function stop(): void {
    controller?.abort()
    controller = null
  }

  function reset(): void {
    if (streaming) stop()
    if (renderTimer !== null) {
      clearTimeout(renderTimer)
      renderTimer = null
    }
    turns = []
    error = ''
  }

  /**
   * The rendered form of an assistant turn.
   *
   * The raw text is what the model produced and what goes back to it on the
   * next turn; the rendered form is only ever a view of it.
   */
  function renderTurn(turn: Turn): void {
    turn.html = renderMarkdown(turn.content)
  }

  /**
   * Re-rendering on every delta would re-parse the whole answer per token,
   * which is quadratic on a long reply. The parse is throttled to a fixed
   * rate instead: the reply keeps up with the stream, and the cost stays
   * proportional to the length rather than to the number of tokens.
   */
  const RENDER_INTERVAL_MS = 100
  let lastRenderAt = 0
  let renderTimer: ReturnType<typeof setTimeout> | null = null

  function scheduleRender(turn: Turn): void {
    if (renderTimer !== null) return
    const wait = Math.max(0, RENDER_INTERVAL_MS - (performance.now() - lastRenderAt))
    renderTimer = setTimeout(() => {
      renderTimer = null
      lastRenderAt = performance.now()
      renderTurn(turn)
    }, wait)
  }

  function flushRender(turn: Turn | undefined): void {
    if (renderTimer !== null) {
      clearTimeout(renderTimer)
      renderTimer = null
    }
    if (turn) renderTurn(turn)
  }

  // A pending render must not outlive the page: the timer is cleared when
  // the component goes away.
  $effect(() => {
    return () => {
      if (renderTimer !== null) {
        clearTimeout(renderTimer)
        renderTimer = null
      }
    }
  })

  async function send(): Promise<void> {
    const text = prompt.trim()
    if (!text || !modelId.trim() || streaming) return

    error = ''
    // The history the model sees is the completed turns; the turn being sent is
    // appended after, so an assistant placeholder never enters the payload.
    const history = turns
      .filter((t) => t.content.trim())
      .map((t) => ({ role: t.role, content: t.content }))

    const userTurn: Turn = { role: 'user', content: text }
    const effort = effectiveThinking
    const replyTurn: Turn = {
      role: 'assistant',
      content: '',
      pending: true,
      ...(effort ? { effort } : {}),
      messageCount: history.length + 1,
    }
    turns = [...turns, userTurn, replyTurn]
    prompt = ''
    streaming = true
    const started = performance.now()

    const ac = new AbortController()
    controller = ac

    try {
      const result = await api.playgroundChatStream(
        {
          model: modelId.trim(),
          messages: [...history, { role: 'user', content: text }],
          ...(keyId ? { keyId } : {}),
          ...(effort ? { reasoningEffort: effort } : {}),
        },
        {
          signal: ac.signal,
          onExchange: (exchange) => {
            const last = turns[turns.length - 1]
            if (!last) return
            // Masked before it enters state: the raw credential never
            // sits in the page, only `Bearer •••` does.
            last.exchange = {
              request: { ...exchange.request, headers: redactHeaders(exchange.request.headers) },
              ...(exchange.response
                ? {
                    response: {
                      ...exchange.response,
                      headers: redactHeaders(exchange.response.headers),
                    },
                  }
                : {}),
            }
          },
          onDelta: (kind, chunk) => {
            // Mutate the last turn through the array so Svelte sees the change;
            // a per-token array copy would be O(n²) over a long answer.
            const last = turns[turns.length - 1]
            if (!last || !last.pending) return
            if (kind === 'content') {
              last.content += chunk
              scheduleRender(last)
            } else last.reasoning = (last.reasoning || '') + chunk
          },
        }
      )
      const last = turns[turns.length - 1]
      flushRender(last)
      if (last) {
        last.pending = false
        last.model = result.model || modelId.trim()
        last.tokens = result.tokens
        last.finish = result.finish || (ac.signal.aborted ? 'stopped' : '')
        last.ms = Math.round((performance.now() - started) / 100) / 10
        if (ac.signal.aborted) last.note = 'Stopped'
        if (!result.text && !result.reasoning && !last.note)
          last.note = 'The model returned no text.'
      }
    } catch (e) {
      const last = turns[turns.length - 1]
      flushRender(last)
      if (ac.signal.aborted) {
        // Stop is a user action, not a failure: keep what arrived and say so.
        if (last) {
          last.pending = false
          last.finish = 'stopped'
          last.note = 'Stopped'
          last.ms = Math.round((performance.now() - started) / 100) / 10
        }
      } else {
        error = message(e)
        if (last) {
          last.pending = false
          last.note = message(e)
        }
      }
    } finally {
      if (controller === ac) controller = null
      streaming = false
    }
  }

  function onKeydown(e: KeyboardEvent): void {
    // Enter sends, Shift+Enter is a newline — the convention every chat client
    // uses, and the reason this is a textarea rather than an input.
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault()
      void send()
    }
  }
</script>

<div class="flex flex-col gap-3 {classes}">
  <p class="text-xs text-text-subtle">
    A conversation with any model the gateway routes, from this dashboard session. No engine key
    needed — each turn goes through the same dispatch path a client's request takes, and the reply
    is the gateway's own answer. Nothing is stored: the conversation ends with this page.
  </p>

  <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
    <div class="space-y-1.5 sm:col-span-2">
      <span class="text-xs text-text-muted">Model</span>
      <button
        type="button"
        aria-haspopup="listbox"
        aria-expanded={pickerOpen}
        onclick={() => (pickerOpen = !pickerOpen)}
        class="flex min-h-11 w-full items-center justify-between gap-2 rounded-[10px] border border-border-subtle bg-surface-2 px-3 py-2 text-left outline-none focus:border-brand-500 cursor-pointer"
      >
        <span class="min-w-0">
          {#if selected}
            <span class="block truncate text-sm text-text-main">{selected.label}</span>
            <span class="block truncate font-code text-[11px] text-text-subtle">
              {selected.providerLabel} · {selected.value}
            </span>
          {:else}
            <span class="block text-sm text-text-subtle">
              {groupsLoaded ? `Choose a model (${modelCount} available)` : 'Loading models…'}
            </span>
          {/if}
        </span>
        <span class="material-symbols-outlined shrink-0 text-[20px] text-text-muted">
          {pickerOpen ? 'expand_less' : 'expand_more'}
        </span>
      </button>

      {#if pickerOpen}
        <div class="rounded-[10px] border border-border-subtle bg-surface">
          <div class="border-b border-border-subtle p-2">
            <input
              type="search"
              bind:value={pickerQuery}
              placeholder="Search provider or model… (-term excludes)"
              aria-label="Search models"
              class="min-h-11 w-full rounded-[8px] border border-border-subtle bg-surface-2 px-3 py-2 text-base text-text-main placeholder:text-text-subtle outline-none focus:border-brand-500 sm:text-sm"
            />
          </div>
          <div class="max-h-[50dvh] overflow-y-auto" role="listbox" aria-label="Models by provider">
            {#each filteredGroups as group (group.id)}
              <div
                class="sticky top-0 z-10 flex items-center gap-2 bg-surface px-3 py-1.5 text-[11px] font-semibold uppercase tracking-wider text-text-muted"
              >
                {group.label}
                <span class="font-normal normal-case text-text-subtle">
                  ({group.models.length})
                </span>
              </div>
              {#each group.models as option (option.value)}
                <button
                  type="button"
                  role="option"
                  aria-selected={modelId === option.value}
                  onclick={() => selectModel(option)}
                  class="flex min-h-11 w-full items-center justify-between gap-2 px-3 py-2 text-left cursor-pointer hover:bg-surface-2 {modelId ===
                  option.value
                    ? 'bg-brand-500/10'
                    : ''}"
                >
                  <span class="min-w-0">
                    <span class="block truncate text-sm text-text-main">{option.label}</span>
                    {#if option.label !== option.value}
                      <span class="block truncate font-code text-[11px] text-text-subtle">
                        {option.value}
                      </span>
                    {/if}
                  </span>
                  {#if modelId === option.value}
                    <span class="material-symbols-outlined shrink-0 text-[18px] text-brand-500">
                      check
                    </span>
                  {/if}
                </button>
              {/each}
            {/each}
            {#if filteredGroups.length === 0}
              <p class="px-3 py-4 text-center text-sm text-text-muted">
                {groupsLoaded ? 'No models match.' : 'Loading models…'}
              </p>
            {/if}
          </div>
          {#if
            pickerQuery.trim() &&
            !modelGroups.some((g) => g.models.some((m) => m.value === pickerQuery.trim()))
          }
            <button
              type="button"
              onclick={selectTypedModel}
              class="flex min-h-11 w-full items-center gap-2 border-t border-border-subtle px-3 py-2 text-left text-sm text-brand-500 cursor-pointer hover:bg-surface-2"
            >
              Use “{pickerQuery.trim()}” as model id
            </button>
          {/if}
        </div>
      {/if}
    </div>

    <label class="block space-y-1.5">
      <span class="text-xs text-text-muted">API key (optional)</span>
      <select
        bind:value={keyId}
        aria-label="API key to bill the turn to"
        class="min-h-11 w-full rounded-[10px] border border-border-subtle bg-surface-2 px-3 py-2 text-base text-text-main outline-none focus:border-brand-500 cursor-pointer sm:text-sm"
      >
        <option value="">Global scope — no key</option>
        {#each keys as k (k.id)}
          <option value={k.id}>{k.name || k.keyDisplay || k.id}</option>
        {/each}
      </select>
    </label>

    <label class="block space-y-1.5">
      <span class="text-xs text-text-muted">Thinking / effort</span>
      <select
        value={effectiveThinking}
        onchange={(e) => (thinking = e.currentTarget.value)}
        disabled={!selected || capsPending || thinkingOpts.levels.length === 0}
        aria-label="Thinking effort for the next turn"
        class="min-h-11 w-full rounded-[10px] border border-border-subtle bg-surface-2 px-3 py-2 text-base text-text-main outline-none focus:border-brand-500 cursor-pointer disabled:cursor-not-allowed disabled:opacity-50 sm:text-sm"
      >
        <option value="">Auto (provider default)</option>
        {#each thinkingOpts.levels as level (level)}
          <option value={level}>{thinkingLabel(level)}</option>
        {/each}
      </select>
      <span class="block text-[11px] text-text-subtle">
        {#if !selected}
          Pick a model to see its thinking levels.
        {:else if capsPending}
          Loading model capabilities…
        {:else if thinkingOpts.source === 'model'}
          Levels this model declares.
        {:else if thinkingOpts.source === 'provider'}
          Model caps unknown — showing {selected.providerLabel} levels.
        {:else if thinkingOpts.source === 'none'}
          This model does not declare reasoning.
        {:else}
          Thinking levels unknown for this model.
        {/if}
        {#if effectiveThinking}
          Sent as <span class="font-code">reasoning_effort</span> and forwarded upstream.
        {/if}
      </span>
    </label>
  </div>

  <div class="flex flex-wrap items-center gap-2">
    {#if turns.length > 0}
      <!-- One control for one decision: whether a reply is read as the model
           wrote it or as the markdown it wrote it in. Raw is kept because the
           markdown view is a rendering of the text, not the text. -->
      <div
        class="flex gap-1 rounded-[8px] border border-border-subtle bg-surface-2 p-0.5"
        role="group"
        aria-label="Reply view"
      >
        {#each REPLY_VIEWS as option (option.value)}
          <button
            type="button"
            aria-pressed={replyView === option.value}
            onclick={() => (replyView = option.value)}
            class="min-h-11 rounded-[6px] px-3 py-1 text-xs sm:min-h-0 sm:px-2.5 sm:text-[11px] font-medium transition-colors cursor-pointer {replyView ===
            option.value
              ? 'bg-surface text-text-main shadow-sm'
              : 'text-text-muted hover:text-text-main'}"
          >
            {option.label}
          </button>
        {/each}
      </div>

      <Button variant="ghost" size="sm" onclick={reset} icon="add" title="Start a new conversation">
        New
      </Button>
    {/if}
  </div>

  {#if turns.length > 0}
    <div
      bind:this={logEl}
      class="flex max-h-[55dvh] sm:max-h-[420px] flex-col gap-3 overflow-y-auto rounded-[10px] border border-border-subtle bg-surface p-3"
      aria-label="Conversation"
      role="log"
    >
      {#each turns as turn, i (i)}
        <div class="flex flex-col gap-1">
          <div class="flex items-center gap-2 text-[11px] text-text-subtle">
            <span class="font-semibold uppercase tracking-wider text-text-muted">
              {turn.role === 'user' ? 'You' : 'Reply'}
            </span>
            {#if turn.role === 'assistant' && turn.model}
              <span class="font-code break-all">{turn.model}</span>
            {/if}
            {#if turn.role === 'assistant' && turn.effort}
              <span>effort {turn.effort}</span>
            {/if}
            {#if turn.role === 'assistant' && turn.pending}
              <span class="text-brand-500">streaming…</span>
            {/if}
            {#if turn.role === 'assistant' && !turn.pending}
              <span class="ml-auto">
                {turn.ms != null ? `${turn.ms}s` : ''}{turn.tokens != null
                  ? ` · ${turn.tokens} tok`
                  : ''}{turn.finish ? ` · ${turn.finish}` : ''}
              </span>
            {/if}
          </div>
          {#if turn.role === 'user'}
            <p class="text-sm whitespace-pre-wrap break-words text-text-main">{turn.content}</p>
          {:else if replyView === 'markdown'}
            <!-- The rendered form. `turn.html` is SafeHtml: the sanitized
                 parse of `turn.content` from the markdown renderer, never
                 the model's own HTML. MarkdownHtml is the only raw-HTML
                 site and accepts nothing else. -->
            <div class="markdown-body text-sm break-words text-text-main">
              <MarkdownHtml html={turn.html ?? null} />
            </div>
          {:else}
            <p class="text-sm whitespace-pre-wrap break-words text-text-main">{turn.content}</p>
          {/if}
          {#if turn.reasoning}
            <details class="text-xs text-text-muted">
              <summary class="cursor-pointer select-none">Reasoning</summary>
              <p class="mt-1 whitespace-pre-wrap break-words font-code text-text-subtle">
                {turn.reasoning}
              </p>
            </details>
          {/if}
          {#if turn.role === 'assistant' && turn.exchange}
            <details class="text-xs text-text-muted">
              <summary class="flex min-h-11 cursor-pointer select-none items-center sm:min-h-0">
                Request / response headers
                {#if turn.exchange.response}
                  <span class="ml-2 font-code text-text-subtle">
                    {turn.exchange.response.status}
                    {turn.exchange.response.statusText}
                  </span>
                {/if}
              </summary>
              <div class="mt-1 space-y-2">
                <div>
                  <p class="font-semibold text-text-muted">
                    Sent — {turn.exchange.request.method}
                    {turn.exchange.request.url}
                  </p>
                  <pre
                    class="overflow-x-auto whitespace-pre-wrap break-all rounded-[8px] bg-surface-2 p-2 font-code text-[11px] text-text-subtle"
                    >{
                      turn.exchange.request.headers
                        .map(([name, value]) => `${name}: ${value}`)
                        .join('\n')
                    }</pre>
                  <p class="mt-1 text-[11px] text-text-subtle">
                    Body: model {turn.model || modelId}, {turn.messageCount ?? 1} message(s),
                    stream{turn.effort ? `, reasoning_effort ${turn.effort}` : ''}. Browser-added
                    headers (Host, Cookie, User-Agent…) are not readable from the page.
                  </p>
                </div>
                <div>
                  <p class="font-semibold text-text-muted">
                    Received{#if turn.exchange.response}
                      — {turn.exchange.response.status} {turn.exchange.response.statusText}
                    {/if}
                  </p>
                  {#if turn.exchange.response}
                    <pre
                      class="overflow-x-auto whitespace-pre-wrap break-all rounded-[8px] bg-surface-2 p-2 font-code text-[11px] text-text-subtle"
                      >{
                        turn.exchange.response.headers
                          .map(([name, value]) => `${name}: ${value}`)
                          .join('\n') || '(no readable headers)'
                      }</pre>
                  {:else}
                    <p class="text-[11px] text-text-subtle">Waiting for the gateway…</p>
                  {/if}
                  <p class="mt-1 text-[11px] text-text-subtle">
                    These are the gateway's response headers. Upstream provider headers are not
                    exposed by the playground endpoint. Credential values are masked.
                  </p>
                </div>
              </div>
            </details>
          {/if}
          {#if turn.note}
            <p class="text-xs text-warning">{turn.note}</p>
          {/if}
        </div>
      {/each}
    </div>
  {/if}

  <label class="block space-y-1.5">
    <span class="text-xs text-text-muted">Prompt</span>
    <textarea
      bind:value={prompt}
      onkeydown={onKeydown}
      rows="3"
      aria-label="Prompt to send"
      placeholder="Ask anything — Enter sends, Shift+Enter adds a line."
      class="w-full px-3 py-2 rounded-[10px] bg-surface-2 border border-border-subtle text-text-main text-base sm:text-sm font-code placeholder:text-text-subtle outline-none focus:border-brand-500 resize-y"
    ></textarea>
  </label>

  <div class="flex items-center gap-3">
    {#if streaming}
      <Button variant="danger" size="lg" class="flex-1 sm:flex-none" onclick={stop} icon="stop">
        Stop
      </Button>
    {:else}
      <Button
        variant="primary"
        size="lg"
        class="flex-1 sm:flex-none"
        onclick={() => void send()}
        disabled={!modelId.trim() || !prompt.trim()}
        icon="send"
      >
        Send
      </Button>
    {/if}
    {#if error}
      <p class="text-xs text-error">{error}</p>
    {/if}
    {#if turns.length === 0 && !streaming}
      <p class="text-xs text-text-subtle">
        Pick a model and send — the reply streams in as the provider produces it, with the model the
        gateway resolved, the token count and the finish reason.
      </p>
    {/if}
  </div>
</div>
