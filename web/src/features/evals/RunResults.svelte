<script lang="ts">
  import type { EvalRun } from '../../api/client'

  interface Props {
    run: EvalRun
  }

  let { run }: Props = $props()
</script>

<div class="rounded-[10px] border border-border bg-surface p-3.5 shadow-sm">
  <div class="flex flex-wrap items-baseline gap-x-3 gap-y-1">
    <h3 class="text-sm font-semibold text-text-main">{run.suiteName}</h3>
    <span
      class="font-code text-xs {run.failed === 0 ? 'text-success' : 'text-error'}"
    >
      {run.passed}/{run.total} passed ({run.passRate}%)
    </span>
    <span class="text-xs text-text-muted">
      {run.targetLabel} · avg {run.avgLatencyMs} ms · {new Date(
        run.createdAt,
      ).toLocaleString()}
    </span>
  </div>
  <ul class="mt-3 space-y-2">
    {#each run.results as result (result.caseId + result.caseName)}
      <li class="border-t border-border-subtle pt-2">
        <div class="flex flex-wrap items-baseline gap-x-2">
          <span
            class="font-code text-[10px] font-bold uppercase tracking-wider {result.passed
              ? 'text-success'
              : 'text-error'}"
          >
            {result.passed ? 'pass' : 'fail'}
          </span>
          <span class="text-sm text-text-main">{result.caseName}</span>
          <span class="font-code text-xs text-text-subtle">{result.durationMs} ms</span>
        </div>
        {#if result.error}
          <p class="mt-1 text-xs text-error">{result.error}</p>
        {/if}
        {#if result.actualSnippet}
          <p
            class="mt-1 whitespace-pre-wrap break-words rounded-lg bg-surface-2 px-2.5 py-2 font-code text-xs text-text-muted"
          >
            {result.actualSnippet}
          </p>
        {/if}
      </li>
    {/each}
  </ul>
</div>
