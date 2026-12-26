<script lang="ts">
  import { untrack } from 'svelte'
  import { api, type EvalCase, type EvalSuite } from '../../api/client'
  import Button from '../../shared/ui/Button.svelte'
  import { notifications } from '../../shared/lib/notifications'

  /**
   * Custom-suite editor. The server is the validator (caps,
   * strategies exact|contains|regex, builtin-id shadow 409);
   * this form only mirrors the cheap checks so a save does not
   * round-trip for an empty field. A case keeps its full
   * message list: the editor edits the last user message and
   * leaves any system/assistant turns untouched.
   */

  interface Props {
    /** Existing custom suite, a builtin to duplicate, or null for new. */
    suite: EvalSuite | null
    onSaved: (saved: EvalSuite) => void
    onCancel: () => void
  }

  let { suite, onSaved, onCancel }: Props = $props()

  // The draft is seeded once from the prop; later prop changes
  // must not clobber edits, hence untrack on every seed read.
  const duplicating = untrack(() => suite !== null && suite.source !== 'custom')

  function blankCase(): EvalCase {
    return {
      id: '',
      name: '',
      model: '',
      input: { messages: [{ role: 'user', content: '' }] },
      expected: { strategy: 'contains', value: '' },
    }
  }

  function cloneCases(source: EvalSuite | null): EvalCase[] {
    if (!source) return [blankCase()]
    return source.cases.map((c) => ({
      ...c,
      id: duplicating ? '' : c.id,
      input: {
        ...c.input,
        messages: c.input.messages.map((m) => ({ ...m })),
      },
      expected: { ...c.expected },
    }))
  }

  let name = $state(
    untrack(() => (duplicating ? `${suite?.name} copy` : (suite?.name ?? ''))),
  )
  let description = $state(untrack(() => suite?.description ?? ''))
  let cases = $state<EvalCase[]>(untrack(() => cloneCases(suite)))
  let saving = $state(false)
  let error = $state('')

  const hasCustomStrategy = $derived(
    cases.some((c) => c.expected.strategy === 'custom'),
  )

  function promptOf(c: EvalCase): string {
    const user = [...c.input.messages].reverse().find((m) => m.role === 'user')
    return user?.content ?? c.input.messages.at(-1)?.content ?? ''
  }

  function setPrompt(c: EvalCase, content: string): void {
    const idx = c.input.messages.map((m) => m.role).lastIndexOf('user')
    if (idx >= 0) c.input.messages[idx].content = content
    else c.input.messages.push({ role: 'user', content })
  }

  function validate(): string {
    if (!name.trim()) return 'Suite name is required.'
    if (cases.length === 0) return 'At least one case is required.'
    for (const [i, c] of cases.entries()) {
      if (!c.name.trim()) return `Case ${i + 1} is missing a name.`
      if (!promptOf(c).trim()) return `Case ${i + 1} is missing a prompt.`
      if (!c.expected.value.trim())
        return `Case ${i + 1} is missing an expected value.`
      if (c.expected.strategy === 'custom')
        return `Case ${i + 1} uses the custom strategy, which has no evaluator; pick exact, contains or regex.`
    }
    return ''
  }

  async function save(): Promise<void> {
    error = validate()
    if (error) return
    saving = true
    try {
      const saved = await api.saveEvalSuite({
        id: duplicating ? '' : (suite?.id ?? ''),
        name: name.trim(),
        description: description.trim(),
        cases: cases.map((c) => ({
          ...c,
          name: c.name.trim(),
          model: c.model?.trim() ?? '',
        })),
      })
      notifications.success(`Suite “${saved.name}” saved`)
      onSaved(saved)
    } catch (e) {
      error = e instanceof Error ? e.message : String(e)
    } finally {
      saving = false
    }
  }

  const inputClass =
    'w-full rounded-lg border border-border bg-surface px-2.5 py-2 text-sm text-text-main outline-none focus:border-brand-500/60'
  const labelClass =
    'font-code text-[10px] uppercase tracking-wider text-text-subtle'
</script>

<div class="space-y-3 rounded-[10px] border border-border bg-surface p-3.5 shadow-sm">
  <h3 class="text-sm font-semibold text-text-main">
    {duplicating ? 'Duplicate as custom suite' : suite ? 'Edit suite' : 'New custom suite'}
  </h3>
  {#if error}
    <div
      class="rounded-[10px] border border-error/40 bg-error/10 px-3.5 py-3 text-sm text-error"
      role="alert"
    >
      {error}
    </div>
  {/if}
  {#if hasCustomStrategy}
    <p class="text-xs leading-relaxed text-text-muted">
      A case below uses the <span class="font-code">custom</span> strategy, which has
      no executable evaluator and always grades failed. Pick exact, contains or
      regex before saving.
    </p>
  {/if}
  <div class="grid gap-3 sm:grid-cols-2">
    <label class="block">
      <span class={labelClass}>Name</span>
      <input class={inputClass} bind:value={name} maxlength="200" />
    </label>
    <label class="block">
      <span class={labelClass}>Description</span>
      <input class={inputClass} bind:value={description} maxlength="2000" />
    </label>
  </div>

  {#each cases as c, i (i)}
    <fieldset class="space-y-2 rounded-lg border border-border-subtle p-3">
      <div class="flex items-center justify-between gap-2">
        <legend class="float-left mr-2 text-xs font-semibold text-text-main">
          Case {i + 1}
        </legend>
        <Button
          variant="ghost"
          size="sm"
          disabled={cases.length === 1}
          onclick={() => (cases = cases.filter((_, j) => j !== i))}
        >
          Remove
        </Button>
      </div>
      <div class="grid gap-2 sm:grid-cols-3">
        <label class="block">
          <span class={labelClass}>Case name</span>
          <input class={inputClass} bind:value={c.name} maxlength="200" />
        </label>
        <label class="block">
          <span class={labelClass}>Model (blank = run target)</span>
          <input class={inputClass} bind:value={c.model} maxlength="300" />
        </label>
        <label class="block">
          <span class={labelClass}>Strategy</span>
          <select class={inputClass} bind:value={c.expected.strategy}>
            <option value="contains">contains</option>
            <option value="exact">exact</option>
            <option value="regex">regex</option>
            {#if c.expected.strategy === 'custom'}
              <option value="custom" disabled>custom (no evaluator)</option>
            {/if}
          </select>
        </label>
      </div>
      <label class="block">
        <span class={labelClass}>
          Prompt{#if c.input.messages.length > 1}
            (last user turn; {c.input.messages.length} messages kept){/if}
        </span>
        <textarea
          class={inputClass}
          rows="3"
          value={promptOf(c)}
          oninput={(e) => setPrompt(c, e.currentTarget.value)}
        ></textarea>
      </label>
      <label class="block">
        <span class={labelClass}>Expected value</span>
        <input class={inputClass} bind:value={c.expected.value} />
      </label>
    </fieldset>
  {/each}

  <div class="flex flex-wrap gap-2">
    <Button variant="secondary" size="sm" onclick={() => (cases = [...cases, blankCase()])}>
      Add case
    </Button>
    <span class="flex-1"></span>
    <Button variant="ghost" size="sm" disabled={saving} onclick={onCancel}>Cancel</Button>
    <Button size="sm" loading={saving} disabled={saving} onclick={save}>Save suite</Button>
  </div>
</div>
