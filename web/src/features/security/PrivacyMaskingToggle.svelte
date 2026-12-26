<script lang="ts">
  import Toggle from '../../shared/ui/Toggle.svelte'

  interface Props {
    checked: boolean
    disabled: boolean
    onchange: (next: boolean) => void
  }

  let { checked, disabled, onchange }: Props = $props()
</script>

<div class="flex items-start justify-between gap-3 border-t border-border-subtle pt-3">
  <div>
    <p class="text-sm font-medium text-text-main">Privacy masking</p>
    <p class="mt-0.5 text-xs leading-relaxed text-text-muted">
      Default off. Detected PII/secrets leave as stable {'{{KIND_hash}}'} placeholders,
      restored in the reply (streaming included). Originals live in request memory
      only; unmaskable requests hold with 503 instead of sending as written.
    </p>
  </div>
  <Toggle {checked} {disabled} label="Enable privacy masking" {onchange} />
</div>
