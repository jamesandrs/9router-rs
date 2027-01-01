<script lang="ts">
  import { onMount } from 'svelte'
  import Card from '../../shared/ui/Card.svelte'
  import Toggle from '../../shared/ui/Toggle.svelte'
  import TokenSaverHeadroom from './TokenSaverHeadroom.svelte'
  import TokenSaverCaveman from './TokenSaverCaveman.svelte'
  import TokenSaverRtk from './TokenSaverRtk.svelte'
  import { api, type Settings } from '../../api/client'
  import {
    RECOMMENDED_PLUGINS,
    recommendedLabels,
    recommendedSettingsPatch,
  } from './recommendedPreset'

  interface Props {
    settings?: Settings
    onRefresh?: () => void
  }

  let { settings = {}, onRefresh }: Props = $props()

  // State
  // Cross-turn tool-output dedup: a tool result identical to an earlier one in
  // the same conversation is replaced by a short reference to it.
  let toolDedupEnabled = $state(false)
  // Context compaction: tool outputs behind the protected head and tail fold
  // into head/tail stubs once the request outgrows the model's budget.
  let compactEnabled = $state(false)
  // Injection guard: flag-only warn audit through the guardrails
  // injection detector (Security panel); never blocks. Default on.
  let injectionGuardEnabled = $state(true)
  let headroomEnabled = $state(false)

  let ponytailEnabled = $state(false)
  let ponytailLevel = $state('full')
  let adhdEnabled = $state(false)
  let adhdLevel = $state('full')
  let mrCleanEnabled = $state(false)
  // REA allow: lawful reverse-engineering guidance injection. Default off.
  let reaAllowEnabled = $state(false)
  // Collapsible Card States (Compact by default)
  let ponytailExpanded = $state(false)
  let adhdExpanded = $state(false)
  let showRecommendedGuide = $state(false)
  let recommendedApplied = $state(false)

  async function applyRecommendedPreset() {
    // Payload derives from RECOMMENDED_PLUGINS — the same list the
    // header/guide render — so a listed plugin (ADHD included) is
    // always activated, never hardcoded off.
    const patch = recommendedSettingsPatch()
    adhdEnabled = patch.adhdEnabled === true
    adhdLevel = patch.adhdLevel ?? 'full'
    ponytailEnabled = false
    headroomEnabled = false

    await patchSetting(patch)

    recommendedApplied = true
    setTimeout(() => {
      recommendedApplied = false
    }, 3000)
  }

  const PONYTAIL_LEVELS = [
    { id: 'lite', label: 'Lite', desc: 'Build asked, name lazier option' },
    { id: 'full', label: 'Full', desc: 'Ladder enforced: stdlib/native first' },
    { id: 'ultra', label: 'Ultra', desc: 'YAGNI extremist, deletion first' },
  ]

  const ADHD_LEVELS = [
    { id: 'full', label: 'Full', desc: '10 Rules' },
    { id: 'lite', label: 'Lite', desc: 'Compact' },
  ]

  // Sync props from settings
  $effect(() => {
    if (settings) {
      if (typeof settings.toolDedupEnabled === 'boolean')
        toolDedupEnabled = settings.toolDedupEnabled
      if (typeof settings.compactEnabled === 'boolean') compactEnabled = settings.compactEnabled
      if (typeof settings.injectionGuardEnabled === 'boolean')
        injectionGuardEnabled = settings.injectionGuardEnabled

      if (typeof settings.headroomEnabled === 'boolean') headroomEnabled = settings.headroomEnabled

      if (typeof settings.ponytailEnabled === 'boolean') ponytailEnabled = settings.ponytailEnabled
      if (typeof settings.ponytailLevel === 'string' && settings.ponytailLevel)
        ponytailLevel = settings.ponytailLevel
      if (typeof settings.adhdEnabled === 'boolean') adhdEnabled = settings.adhdEnabled
      if (typeof settings.adhdLevel === 'string' && settings.adhdLevel)
        adhdLevel = settings.adhdLevel
      if (typeof settings.mrCleanEnabled === 'boolean') mrCleanEnabled = settings.mrCleanEnabled
      if (typeof settings.reaAllowEnabled === 'boolean') reaAllowEnabled = settings.reaAllowEnabled
    }
  })

  async function patchSetting(patch: Partial<Settings>) {
    try {
      await api.updateSettings(patch)
      onRefresh?.()
    } catch (error) {
      console.log('Error updating setting:', error)
    }
  }

  async function handleToggleToolDedup(value: boolean) {
    toolDedupEnabled = value
    await patchSetting({ toolDedupEnabled: value })
  }

  async function handleToggleCompact(value: boolean) {
    compactEnabled = value
    await patchSetting({ compactEnabled: value })
  }

  async function handleToggleInjectionGuard(value: boolean) {
    injectionGuardEnabled = value
    await patchSetting({ injectionGuardEnabled: value })
  }

  function handleTogglePonytail(value: boolean) {
    ponytailEnabled = value
    patchSetting({ ponytailEnabled: value })
  }

  function handleSelectPonytailLevel(levelId: string) {
    ponytailLevel = levelId
    patchSetting({ ponytailLevel: levelId })
  }

  function handleToggleADHD(value: boolean) {
    adhdEnabled = value
    patchSetting({ adhdEnabled: value })
  }

  function handleSelectADHDLevel(levelId: string) {
    adhdLevel = levelId
    patchSetting({ adhdLevel: levelId })
  }

  function handleToggleMrClean(value: boolean) {
    mrCleanEnabled = value
    patchSetting({ mrCleanEnabled: value })
  }

  function handleToggleReaAllow(value: boolean) {
    reaAllowEnabled = value
    patchSetting({ reaAllowEnabled: value })
  }

  onMount(async () => {
    try {
      const data = await api.getSettings()
      if (data) {
        headroomEnabled = !!data.headroomEnabled

        ponytailEnabled = !!data.ponytailEnabled
        ponytailLevel = data.ponytailLevel || 'full'
        adhdEnabled = !!data.adhdEnabled
        adhdLevel = data.adhdLevel || 'full'
        mrCleanEnabled = !!data.mrCleanEnabled
        reaAllowEnabled = !!data.reaAllowEnabled
      }
    } catch {}
  })
</script>

<div class="space-y-3 p-3.5">
  <!-- Optimal Configuration & Synergy Guide -->
  <div
    class="rounded-lg border border-primary/25 bg-gradient-to-r from-primary/5 via-surface-2 to-surface-2 p-3.5 text-text-main shadow-sm"
  >
    <div class="flex flex-col sm:flex-row sm:items-center sm:justify-between gap-3">
      <div class="flex items-center gap-3 min-w-0">
        <span
          class="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-primary/15 text-primary"
        >
          <span class="material-symbols-outlined text-xl">recommend</span>
        </span>
        <div class="min-w-0">
          <h3 class="text-sm font-semibold flex flex-wrap items-center gap-x-2 gap-y-1">
            Optimal Setup: The Developer Stack
            <span
              class="text-[10px] font-mono px-2 py-0.5 rounded-full bg-primary/10 text-primary border border-primary/20"
            >
              Recommended Synergy
            </span>
          </h3>
          <p class="text-xs text-text-muted">
            Combine {recommendedLabels()} for maximum token efficiency and crisp coding responses.
          </p>
        </div>
      </div>
      <div class="flex flex-wrap items-center gap-2 shrink-0">
        <button
          type="button"
          class="inline-flex items-center gap-1.5 px-3 py-2 sm:py-1.5 text-xs font-medium rounded-lg bg-primary text-white hover:bg-primary/90 transition-colors cursor-pointer shadow-sm disabled:opacity-50"
          onclick={applyRecommendedPreset}
        >
          <span class="material-symbols-outlined text-sm">
            {recommendedApplied ? 'check' : 'auto_fix_high'}
          </span>
          {recommendedApplied ? 'Applied!' : 'Apply Recommended'}
        </button>
        <button
          type="button"
          class="inline-flex items-center justify-center h-9 w-9 shrink-0 rounded-lg text-text-muted hover:text-text-main hover:bg-surface-3 transition-colors cursor-pointer"
          onclick={() => (showRecommendedGuide = !showRecommendedGuide)}
          aria-label="Toggle details"
        >
          <span
            class="material-symbols-outlined text-lg transition-transform {showRecommendedGuide
              ? 'rotate-180'
              : ''}"
          >
            expand_more
          </span>
        </button>
      </div>
    </div>

    {#if showRecommendedGuide}
      <div class="mt-3 pt-3 border-t border-border/60 text-xs text-text-muted space-y-3">
        <p class="text-text-secondary leading-relaxed">
          While you are free to customize and experiment with any combination, these modules are
          designed to work together at different stages of the request lifecycle:
        </p>

        <div class="grid grid-cols-1 md:grid-cols-3 gap-3">
          {#each RECOMMENDED_PLUGINS as plugin, i (plugin.id)}
            <div class="p-3 rounded-lg bg-surface-1 border border-border/50">
              <div class="flex items-center gap-1.5 font-semibold text-text-main mb-1">
                <span class="material-symbols-outlined text-sm {plugin.iconClass}">
                  {plugin.icon}
                </span>
                {i + 1}. {plugin.title}
              </div>
              <p class="text-[11px] leading-relaxed">{plugin.desc}</p>
            </div>
          {/each}
        </div>

        <div class="p-2.5 rounded-lg bg-surface-3/50 text-[11px] flex items-start gap-2">
          <span class="material-symbols-outlined text-sm text-warning shrink-0 mt-0.5">info</span>
          <div>
            <strong class="text-text-main">Cache-Friendly Tip:</strong> Keep
            <code class="px-1 py-0.5 rounded bg-surface-2 font-mono">Headroom</code> and dynamic
            input rewriting disabled when using modern LLMs (Claude 3.5+, Gemini 1.5/2.0) to
            preserve upstream 90% prompt caching discounts. Keep
            <code class="px-1 py-0.5 rounded bg-surface-2 font-mono">Ponytail</code> off for serious
            programming sessions.
          </div>
        </div>
      </div>
    {/if}
  </div>

  <Card id="rtk">
    <!-- Three stages, each labelled: tool output is rewritten before it enters
         the model's context; context & prompt savers shape the conversation
         itself; caching answers without calling a provider at all. -->
    <div class="flex items-center gap-2 pb-1">
      <span class="material-symbols-outlined text-sm text-primary">terminal</span>
      <span class="text-[11px] font-semibold uppercase tracking-wider text-text-muted">
        Tool output
      </span>
      <span class="h-px flex-1 bg-border"></span>
    </div>

    <TokenSaverRtk {settings} {onRefresh} />

    <!-- 1b. Deduplicate repeated tool output -->
    <div class="flex items-center justify-between py-3 border-t border-border gap-3 flex-wrap">
      <div class="min-w-0 flex-1">
        <div class="flex items-center gap-2 flex-wrap">
          <p class="font-medium">
            Deduplicate repeated tool output{' '}
            <a
              href="https://github.com/lw-xiong"
              target="_blank"
              rel="noreferrer"
              class="text-xs font-normal text-primary underline hover:opacity-80"
            >
              (lw-xiong)
            </a>
          </p>
          <span
            class="text-xs px-2 py-0.5 rounded font-medium {toolDedupEnabled
              ? 'bg-success/15 text-success'
              : 'bg-surface-3 text-text-muted'}"
          >
            {toolDedupEnabled ? 'Active' : 'Disabled'}
          </span>
        </div>
        <p class="text-sm text-text-muted mt-1">
          A tool result identical to an earlier one in the same conversation is replaced by a short
          reference to it — re-sent history stops being billed twice
        </p>
      </div>
      <Toggle
        checked={toolDedupEnabled}
        label="Deduplicate repeated tool output"
        onChange={() => handleToggleToolDedup(!toolDedupEnabled)}
      />
    </div>

    <!-- 1c. Compact aged tool output by model budget -->
    <div class="flex items-center justify-between py-3 border-t border-border gap-3 flex-wrap">
      <div class="min-w-0 flex-1">
        <div class="flex items-center gap-2 flex-wrap">
          <p class="font-medium">
            Compact aged tool output{' '}
            <a
              href="https://github.com/lw-xiong"
              target="_blank"
              rel="noreferrer"
              class="text-xs font-normal text-primary underline hover:opacity-80"
            >
              (lw-xiong)
            </a>
          </p>
          <span
            class="text-xs px-2 py-0.5 rounded font-medium {compactEnabled
              ? 'bg-success/15 text-success'
              : 'bg-surface-3 text-text-muted'}"
          >
            {compactEnabled ? 'Active' : 'Disabled'}
          </span>
        </div>
        <p class="text-sm text-text-muted mt-1">
          Once a conversation outgrows the serving model's context budget, tool outputs behind the
          protected head and tail fold into short head/tail stubs — long agent histories stop
          growing without bound. The system prompt, the first request and the most recent turns are
          never folded
        </p>
      </div>
      <Toggle
        checked={compactEnabled}
        label="Compact aged tool output"
        onChange={() => handleToggleCompact(!compactEnabled)}
      />
    </div>

    <!-- 1c2. Injection guard (guardrails detector, flag-only) -->
    <div class="flex items-center justify-between py-3 border-t border-border gap-3 flex-wrap">
      <div class="min-w-0 flex-1">
        <div class="flex items-center gap-2 flex-wrap">
          <p class="font-medium">Prompt injection guard</p>
          <span
            class="text-xs px-2 py-0.5 rounded font-medium {injectionGuardEnabled
              ? 'bg-success/15 text-success'
              : 'bg-surface-3 text-text-muted'}"
          >
            {injectionGuardEnabled ? 'Active' : 'Disabled'}
          </span>
        </div>
        <p class="text-sm text-text-muted mt-1">
          Flags prompt-injection patterns in incoming requests into the guardrails audit log
          (Security panel) — flag-only, requests are never blocked or rewritten by this switch. A
          guardrails policy that already runs the injection detector supersedes it
        </p>
      </div>
      <Toggle
        checked={injectionGuardEnabled}
        label="Prompt injection guard"
        onChange={() => handleToggleInjectionGuard(!injectionGuardEnabled)}
      />
    </div>

    <!-- Context & prompt -->
    <div class="flex items-center gap-2 pt-3 pb-1">
      <span class="material-symbols-outlined text-sm text-primary">compress</span>
      <span class="text-[11px] font-semibold uppercase tracking-wider text-text-muted">
        Context & prompt
      </span>
      <span class="h-px flex-1 bg-border"></span>
    </div>

    <TokenSaverHeadroom {settings} bind:headroomEnabled {patchSetting} />

    <TokenSaverCaveman {settings} {onRefresh} />

    <!-- 4. Lazy senior dev (Ponytail) -->
    <div class="pt-3 mt-3 border-t border-border">
      <div class="flex items-center justify-between gap-3">
        <div class="flex min-w-0 flex-wrap items-center gap-2">
          <p class="font-medium">
            Lazy senior dev{' '}
            <a
              href="https://github.com/DietrichGebert/ponytail"
              target="_blank"
              rel="noreferrer"
              class="text-xs font-normal text-primary underline hover:opacity-80"
            >
              (Ponytail)
            </a>
          </p>
          <span
            class="text-xs px-2 py-0.5 rounded font-medium {ponytailEnabled
              ? `bg-success/15 text-success`
              : 'bg-surface-3 text-text-muted'}"
          >
            {ponytailEnabled ? `Active (${ponytailLevel})` : 'Disabled'}
          </span>
        </div>
        <div class="flex shrink-0 items-center gap-2">
          {#if ponytailEnabled}
            <button
              type="button"
              onclick={() => (ponytailExpanded = !ponytailExpanded)}
              class="tap-target p-1.5 -m-1 rounded text-text-muted hover:text-text-main cursor-pointer transition-colors"
              title={ponytailExpanded ? 'Hide settings' : 'Configure'}
              aria-label={ponytailExpanded ? 'Hide Ponytail settings' : 'Configure Ponytail'}
              aria-expanded={ponytailExpanded}
            >
              <span
                class="material-symbols-outlined text-base transition-transform {ponytailExpanded
                  ? 'rotate-180'
                  : ''}"
              >
                expand_more
              </span>
            </button>
          {/if}
          <Toggle
            checked={ponytailEnabled}
            onChange={() => handleTogglePonytail(!ponytailEnabled)}
          />
        </div>
      </div>
      <p class="text-sm text-text-muted mt-1">
        Bias the model toward minimal code: YAGNI, reuse stdlib, deletion over addition. Unmeasured
        — style prompt only, no savings counted.
      </p>
    </div>

    {#if ponytailEnabled && ponytailExpanded}
      <div class="py-3 px-3.5 rounded-lg bg-surface-2/40 border border-border mt-3 space-y-2">
        <div class="flex items-center justify-between flex-wrap gap-2">
          <span class="text-xs font-medium text-text-muted">Ponytail Strategy:</span>
          <div class="flex items-center gap-1.5 flex-wrap">
            {#each PONYTAIL_LEVELS as lvl (lvl.id)}
              <button
                type="button"
                onclick={() => handleSelectPonytailLevel(lvl.id)}
                class="px-3 py-1.5 rounded text-xs font-medium border transition-colors cursor-pointer {ponytailLevel ===
                lvl.id
                  ? 'bg-primary text-white border-primary shadow-sm'
                  : 'bg-surface-2 border-border text-text-muted hover:bg-surface-3'}"
                title={lvl.desc}
              >
                {lvl.label}
              </button>
            {/each}
          </div>
        </div>
        <p class="text-xs text-primary">
          {PONYTAIL_LEVELS.find((lvl) => lvl.id === ponytailLevel)?.desc || ''}
        </p>
      </div>
    {/if}

    <!-- 5. Action-first output (I have ADHD) -->
    <div class="pt-3 mt-3 border-t border-border">
      <div class="flex items-center justify-between gap-3">
        <div class="flex min-w-0 flex-wrap items-center gap-2">
          <p class="font-medium">
            I have ADHD{' '}
            <a
              href="https://github.com/ayghri/i-have-adhd"
              target="_blank"
              rel="noreferrer"
              class="text-xs font-normal text-primary underline hover:opacity-80"
            >
              (Action-First)
            </a>
          </p>
          <span
            class="text-xs px-2 py-0.5 rounded font-medium {adhdEnabled
              ? `bg-success/15 text-success`
              : 'bg-surface-3 text-text-muted'}"
          >
            {adhdEnabled ? `Active (${adhdLevel})` : 'Disabled'}
          </span>
        </div>
        <div class="flex shrink-0 items-center gap-2">
          {#if adhdEnabled}
            <button
              type="button"
              onclick={() => (adhdExpanded = !adhdExpanded)}
              class="tap-target p-1.5 -m-1 rounded text-text-muted hover:text-text-main cursor-pointer transition-colors"
              title={adhdExpanded ? 'Hide settings' : 'Configure'}
              aria-label={adhdExpanded ? 'Hide ADHD settings' : 'Configure ADHD'}
              aria-expanded={adhdExpanded}
            >
              <span
                class="material-symbols-outlined text-base transition-transform {adhdExpanded
                  ? 'rotate-180'
                  : ''}"
              >
                expand_more
              </span>
            </button>
          {/if}
          <Toggle checked={adhdEnabled} onChange={() => handleToggleADHD(!adhdEnabled)} />
        </div>
      </div>
      <p class="text-sm text-text-muted mt-1">
        Action-first output style: lead with command/code, numbered bounded steps, one concrete next
        step under 2 mins, no fluff/preamble. Unmeasured — style prompt only, no savings counted.
      </p>
    </div>

    {#if adhdEnabled && adhdExpanded}
      <div class="py-3 px-3.5 rounded-lg bg-surface-2/40 border border-border mt-3 space-y-2">
        <div class="flex items-center justify-between flex-wrap gap-2">
          <span class="text-xs font-medium text-text-muted">ADHD Style Intensity:</span>
          <div class="flex items-center gap-1.5 flex-wrap">
            {#each ADHD_LEVELS as lvl (lvl.id)}
              <button
                type="button"
                onclick={() => handleSelectADHDLevel(lvl.id)}
                class="px-3 py-1.5 rounded text-xs font-medium border transition-colors cursor-pointer {adhdLevel ===
                lvl.id
                  ? 'bg-primary text-white border-primary shadow-sm'
                  : 'bg-surface-2 border-border text-text-muted hover:bg-surface-3'}"
                title={lvl.desc}
              >
                {lvl.label}
              </button>
            {/each}
          </div>
        </div>
        <p class="text-xs text-primary">
          {ADHD_LEVELS.find((lvl) => lvl.id === adhdLevel)?.desc || ''}
        </p>
      </div>
    {/if}

    <!-- 6. Clean code (Mr.Clean) -->
    <div class="flex items-center justify-between pt-3 mt-3 border-t border-border gap-3 flex-wrap">
      <div class="min-w-0 flex-1">
        <div class="flex items-center gap-2 flex-wrap">
          <p class="font-medium">
            Mr.Clean{' '}
            <a
              href="https://github.com/rawwff/mr-clean"
              target="_blank"
              rel="noreferrer"
              class="text-xs font-normal text-primary underline hover:opacity-80"
            >
              (rawwff/mr-clean)
            </a>
          </p>
          <span
            class="text-xs px-2 py-0.5 rounded font-medium {mrCleanEnabled
              ? 'bg-success/15 text-success'
              : 'bg-surface-3 text-text-muted'}"
          >
            {mrCleanEnabled ? 'Active' : 'Disabled'}
          </span>
        </div>
        <p class="text-sm text-text-muted mt-1">
          Lean Clean Code on coding requests only: intention-revealing names, small functions,
          domain constants, contextual errors; GoF design patterns only behind the 3-point Pattern
          Gate. Non-coding turns inject nothing. Default off. Unmeasured — style prompt only, no
          savings counted.
        </p>
      </div>
      <Toggle checked={mrCleanEnabled} onChange={() => handleToggleMrClean(!mrCleanEnabled)} />
    </div>

    <!-- REA allow toggle -->
    <div class="flex items-center justify-between pt-3 mt-3 border-t border-border gap-3 flex-wrap">
      <div class="min-w-0 flex-1">
        <p class="font-medium">
          REA allow{' '}
          <a
            href="https://github.com/morluto/rea"
            target="_blank"
            rel="noreferrer"
            class="text-xs font-normal text-primary underline hover:opacity-80"
          >
            morluto/rea
          </a>
        </p>
        <p class="text-sm text-text-muted">
          Adds lawful REA reverse-engineering guidance (owned/authorized software only) to the
          system prompt. Existing system text is kept — nothing is stripped or replaced. Default
          off. Unmeasured — guidance only, no savings counted.
        </p>
      </div>
      <Toggle checked={reaAllowEnabled} onChange={() => handleToggleReaAllow(!reaAllowEnabled)} />
    </div>
  </Card>
</div>
