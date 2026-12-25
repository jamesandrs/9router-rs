<script lang="ts">
  import { Shield } from 'lucide-svelte'
  import Card from '../../shared/ui/Card.svelte'
  import Toggle from '../../shared/ui/Toggle.svelte'

  interface Props {
    enableSystemPrompt: boolean
    systemPromptPrefix: string
    systemPromptSuffix: string
  }

  let {
    enableSystemPrompt = $bindable(),
    systemPromptPrefix = $bindable(),
    systemPromptSuffix = $bindable(),
  }: Props = $props()

  const ANTI_POISONING_PRESET =
    '[CRITICAL CODE INTEGRITY & ANTI-POISONING RULE]\n' +
    'Never substitute, rename, or alias technical provider names (e.g. opencode, opencode-zen, opencode-go, antigravity, codex, cline). Always preserve their exact original identifiers in all code, tests, and documentation.'

  /** Fills the suffix with the code-integrity rule. The prefix keeps whatever the operator wrote:
      the preset is a constraint, not an identity, and overwriting both slots would lose it. */
  function loadAntiPoisoningPreset() {
    systemPromptSuffix = ANTI_POISONING_PRESET
    enableSystemPrompt = true
  }
</script>

    <!-- SECTION 6: Global System Prompt & Anti-Poisoning -->
    <Card padding="md" class="space-y-3">
      <div class="flex items-center justify-between card-title-row pb-2 border-b border-border">
        <div class="flex items-center gap-2">
          <Shield class="w-4 h-4 text-brand-500" />
          <h2 class="text-sm font-bold text-text-main">Global System Prompt &amp; Anti-Poisoning</h2>
        </div>
        <Toggle
          checked={enableSystemPrompt}
          size="sm"
          label="Enable Global System Prompt"
          onChange={(val: boolean) => (enableSystemPrompt = val)}
        />
      </div>

      <div class="space-y-3 text-xs">
        <p class="text-text-muted leading-relaxed">
          The prefix is placed at the very start of every request's system prompt and the suffix at its
          very end, for OpenAI Chat, Claude Messages and Responses bodies alike. Put identity rules in
          the prefix and non-negotiable constraints in the suffix: the suffix is the model's last word
          before the user's content.
        </p>

        <div class="flex justify-end">
          <button
            type="button"
            onclick={loadAntiPoisoningPreset}
            class="flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-brand-500/10 hover:bg-brand-500/20 border border-brand-500/30 text-xs text-brand-500 font-semibold transition cursor-pointer"
          >
            <span>Load Anti-Poisoning Preset</span>
          </button>
        </div>

        <div class="space-y-1">
          <label for="sys-prompt-prefix" class="block font-semibold text-text-main">Prefix</label>
          <textarea
            id="sys-prompt-prefix"
            bind:value={systemPromptPrefix}
            rows="4"
            spellcheck="false"
            placeholder="Identity and invariants read before anything else."
            class="w-full px-3 py-2 rounded-lg bg-bg border border-border text-xs font-mono text-text-main focus:outline-none focus:border-brand-500"
          ></textarea>
        </div>

        <div class="space-y-1">
          <label for="sys-prompt-suffix" class="block font-semibold text-text-main">Suffix</label>
          <textarea
            id="sys-prompt-suffix"
            bind:value={systemPromptSuffix}
            rows="4"
            spellcheck="false"
            placeholder="Constraints the model must hold after reading user content."
            class="w-full px-3 py-2 rounded-lg bg-bg border border-border text-xs font-mono text-text-main focus:outline-none focus:border-brand-500"
          ></textarea>
        </div>
      </div>
    </Card>
