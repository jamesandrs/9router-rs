<script lang="ts">
  import JsonPayloadTree from './JsonPayloadTree.svelte'

  interface Props {
    value: unknown
    depth?: number
    budget?: { nodes: number }
  }
  let { value, depth = 0, budget = { nodes: 400 } }: Props = $props()

  const MAX_DEPTH = 8
  const MAX_CHILDREN = 100
  const MAX_STRING = 2000

  function entriesOf(v: unknown): [string, unknown][] | null {
    if (Array.isArray(v)) return v.map((item, i) => [String(i), item])
    if (v !== null && typeof v === 'object') return Object.entries(v as Record<string, unknown>)
    return null
  }
  function scalarText(v: unknown): string {
    if (typeof v === 'string') {
      const text = v.length > MAX_STRING ? `${v.slice(0, MAX_STRING)}…` : v
      return JSON.stringify(text)
    }
    return String(v)
  }
  function summaryOf(v: unknown, count: number): string {
    return Array.isArray(v) ? `[ ${count} items ]` : `{ ${count} keys }`
  }

  const entries = $derived(entriesOf(value))
  const exhausted = $derived(budget.nodes-- <= 0)
</script>

{#if entries === null}
  <span
    class={
      typeof value === 'string'
        ? 'text-emerald-600 dark:text-emerald-400'
        : 'text-amber-600 dark:text-amber-400'
    }
  >
    {scalarText(value)}
  </span>
{:else if entries.length === 0}
  <span class="text-text-muted">{Array.isArray(value) ? '[]' : '{}'}</span>
{:else if depth >= MAX_DEPTH || exhausted}
  <span class="text-text-muted">{summaryOf(value, entries.length)} …</span>
{:else}
  <details open={depth < 2} class="min-w-0">
    <summary class="cursor-pointer text-text-muted hover:text-text-main select-none">
      {summaryOf(value, entries.length)}
    </summary>
    <div class="ml-3 border-l border-border-subtle pl-3 space-y-0.5">
      {#each entries.slice(0, MAX_CHILDREN) as [key, child] (key)}
        <div class="flex gap-1.5 min-w-0">
          <span class="shrink-0 text-sky-600 dark:text-sky-400">{JSON.stringify(key)}:</span>
          <span class="min-w-0 break-words whitespace-pre-wrap">
            <JsonPayloadTree value={child} depth={depth + 1} {budget} />
          </span>
        </div>
      {/each}
      {#if entries.length > MAX_CHILDREN}
        <div class="text-text-muted">
          … {entries.length - MAX_CHILDREN} more (copy gets full JSON)
        </div>
      {/if}
    </div>
  </details>
{/if}
