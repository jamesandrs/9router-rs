<script module lang="ts">
  export type { ConnectionUpdate } from '../../features/connections/EditConnectionModal.svelte'
</script>
<script lang="ts">
  import Real from '../../features/connections/EditConnectionModal.svelte'
  let props = $props()
</script>
<Real {...props} />
