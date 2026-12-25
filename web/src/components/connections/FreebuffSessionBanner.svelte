<script module lang="ts">
  export type { ConnectionOption } from '../../features/connections/FreebuffSessionBanner.svelte'
</script>
<script lang="ts">
  import Real from '../../features/connections/FreebuffSessionBanner.svelte'
  let props = $props()
</script>
<Real {...props} />
