<script module lang="ts">
  export type { CompatibleNodeType } from '../../features/connections/AddCompatibleNodeModal.svelte'
</script>
<script lang="ts">
  import Real from '../../features/connections/AddCompatibleNodeModal.svelte'
  let props = $props()
</script>
<Real {...props} />
