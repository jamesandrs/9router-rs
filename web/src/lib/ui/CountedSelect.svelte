<script module lang="ts">
  export type { CountedOption } from '../../shared/ui/CountedSelect.svelte'
</script>
<script lang="ts">
  import Real from '../../shared/ui/CountedSelect.svelte'
  let props = $props()
</script>
<Real {...props} />
