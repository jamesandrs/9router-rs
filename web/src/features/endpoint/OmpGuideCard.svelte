<script lang="ts">
  import Card from '../../shared/ui/Card.svelte'
  import Button from '../../shared/ui/Button.svelte'
  import { copyToClipboard } from '../../shared/lib/clipboard'
  interface Props { localOrigin: string; hasApiKey: boolean }
  let { localOrigin: _localOrigin, hasApiKey: _hasApiKey }: Props = $props()
  let copied = $state(false)
  function copy() { copyToClipboard('9router-rs connect --omp'); copied = true; setTimeout(() => (copied = false), 2000) }
</script>
<Card padding="xs">
  <h2 class="text-sm font-semibold text-text-main">oh-my-pi (omp)</h2>
  <p class="mt-1 text-xs text-text-muted">One command writes the managed discovery block:</p>
  <pre class="mt-2 overflow-x-auto rounded-[10px] bg-surface-2 p-3 font-mono text-xs">9router-rs connect --omp</pre>
  <div class="mt-2"><Button size="sm" variant="secondary" onclick={copy}>{copied ? 'Copied' : 'Copy command'}</Button></div>
</Card>
