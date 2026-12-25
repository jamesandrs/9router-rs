<script module lang="ts">
  export type {
    ModelCaps,
    ModelLimits,
  } from '../../features/connections/AddCustomModelModal.svelte'
</script>
<script lang="ts">
  import Real from '../../features/connections/AddCustomModelModal.svelte'
  let props = $props()
</script>
<Real {...props} />
