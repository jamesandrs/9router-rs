<script lang="ts">
  // oh-my-pi (omp) setup card on the Endpoint page: the
  // models.yml snippet (discovery, no static models
  // list) with copy + download. Content comes from the
  // pure ompGuide builder shared with the CLI tools
  // catalog — it names the NINEROUTER_API_KEY env var
  // (or auth: none when no key exists) and never embeds
  // a real key.
  import Button from '../../shared/ui/Button.svelte'
  import Card from '../../shared/ui/Card.svelte'
  import { copyToClipboard } from '../../shared/lib/clipboard'
  import { buildOmpGuide, OMP_MODELS_YML_PATH } from '../../shared/lib/ompGuide'

  interface Props {
    localOrigin: string
    hasApiKey: boolean
  }
  let { localOrigin, hasApiKey }: Props = $props()

  let guide = $derived(buildOmpGuide({ origin: localOrigin, hasApiKey }))
  let copied = $state(false)

  function copyYaml() {
    copyToClipboard(guide.yaml)
    copied = true
    setTimeout(() => (copied = false), 2000)
  }

  function downloadYaml() {
    const blob = new Blob([`${guide.yaml}\n`], { type: 'text/yaml' })
    const url = URL.createObjectURL(blob)
    const a = document.createElement('a')
    a.href = url
    a.download = 'models.yml'
    a.click()
    URL.revokeObjectURL(url)
  }
</script>

<Card padding="xs">
  <div class="mb-1 flex h-6 items-center gap-1.5">
    <span class="material-symbols-outlined text-[16px] text-brand-500">terminal</span>
    <h2 class="shrink-0 text-sm font-semibold text-text-main leading-none">oh-my-pi (omp)</h2>
    <p class="hidden min-w-0 truncate text-xs text-text-muted leading-none sm:block">
      Register this gateway in {OMP_MODELS_YML_PATH} — models are discovered, not listed
    </p>
  </div>
  <pre class="overflow-x-auto rounded-[10px] bg-surface-2 p-3 font-mono text-xs text-text-main">{
    guide.yaml
  }</pre>
  {#if guide.exportLine}
    <p class="mt-2 text-xs text-text-muted">
      Set the key in your shell (never paste the real key into models.yml):
      <code class="font-mono text-text-main">{guide.exportLine}</code>
    </p>
  {:else}
    <p class="mt-2 text-xs text-text-muted">
      No API key exists yet, so this uses <code class="font-mono text-text-main">auth: none</code>.
      Create a key above and this card switches to the env-var variant.
    </p>
  {/if}
  <p class="mt-1 text-xs text-text-muted">
    Then run <code class="font-mono text-text-main">omp models refresh 9router</code> — discovery
    reads {guide.baseUrl}/models, so every connected provider (including
    <code class="font-mono text-text-main">ollama-local/&lt;name&gt;:&lt;tag&gt;</code>) appears
    with its prefixed id.
  </p>
  <div class="mt-2 flex gap-2">
    <Button size="sm" variant="secondary" onclick={copyYaml}>
      {copied ? 'Copied' : 'Copy models.yml'}
    </Button>
    <Button size="sm" variant="secondary" onclick={downloadYaml}>Download models.yml</Button>
  </div>
</Card>
