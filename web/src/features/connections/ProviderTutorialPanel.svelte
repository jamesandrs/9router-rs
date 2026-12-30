<script lang="ts">
  import { untrack } from 'svelte'
  import type { ProviderTutorial } from './providerTutorial'

  interface Props {
    tutorial: ProviderTutorial
    /** Open on first render (beginners with nothing connected yet). */
    defaultOpen?: boolean
  }

  let { tutorial, defaultOpen = false }: Props = $props()

  // Initialised once per mount; callers key this component by provider id so
  // switching providers re-applies that page's default instead of carrying
  // the previous page's open/closed choice across.
  let open = $state(untrack(() => defaultOpen))
</script>

<section class="rounded-[10px] border border-border bg-surface-2/60" aria-label={tutorial.title}>
  <button
    type="button"
    class="flex w-full min-h-11 items-center gap-2 px-3.5 py-2.5 text-left cursor-pointer"
    aria-expanded={open}
    onclick={() => (open = !open)}
  >
    <span class="material-symbols-outlined text-[18px] text-brand-500 shrink-0" aria-hidden="true">
      school
    </span>
    <span class="min-w-0 flex-1">
      <span class="block truncate text-sm font-semibold text-text-main">{tutorial.title}</span>
      <span class="block text-[11px] text-text-muted">{tutorial.badge} · step-by-step guide</span>
    </span>
    <span
      class="material-symbols-outlined text-[18px] text-text-muted shrink-0 transition-transform {open
        ? 'rotate-180'
        : ''}"
      aria-hidden="true"
    >
      expand_more
    </span>
  </button>

  {#if open}
    <div class="space-y-3 border-t border-border px-3.5 py-3">
      <p class="text-xs leading-relaxed text-text-muted">{tutorial.summary}</p>

      <ol class="space-y-3">
        {#each tutorial.steps as step, i (step.title)}
          <li class="flex gap-2.5">
            <span
              class="mt-px flex h-5 w-5 shrink-0 items-center justify-center rounded-full bg-brand-500/15 text-[11px] font-bold text-brand-500"
              aria-hidden="true"
            >
              {i + 1}
            </span>
            <div class="min-w-0">
              <p class="text-xs font-semibold text-text-main">{step.title}</p>
              <p class="mt-0.5 text-xs leading-relaxed break-words text-text-muted">
                {step.body}
              </p>
            </div>
          </li>
        {/each}
      </ol>

      {#if tutorial.keyUrl}
        <a
          href={tutorial.keyUrl}
          target="_blank"
          rel="noopener noreferrer"
          class="inline-flex min-h-9 items-center gap-1.5 rounded-lg border border-border bg-surface px-3 py-1.5 text-xs font-medium text-brand-500 hover:border-brand-500/40"
        >
          <span class="material-symbols-outlined text-[14px]" aria-hidden="true">open_in_new</span>
          {tutorial.keyUrlLabel || 'Provider website'}
        </a>
      {/if}

      {#if tutorial.warnings.length > 0}
        <div class="space-y-1.5 rounded-lg border border-amber-500/30 bg-amber-500/10 p-3">
          {#each tutorial.warnings as warning (warning)}
            <p class="flex gap-1.5 text-[11px] leading-relaxed text-amber-700 dark:text-amber-300">
              <span class="material-symbols-outlined mt-px shrink-0 text-[14px]" aria-hidden="true">
                warning
              </span>
              <span class="min-w-0 break-words">{warning}</span>
            </p>
          {/each}
        </div>
      {/if}
    </div>
  {/if}
</section>
