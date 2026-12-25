<script module lang="ts">
  export type {
    AutoPingSchedule,
    AutoPingSaveResult,
  } from '../../features/quota/AutoPingScheduleModal.svelte'
</script>
<script lang="ts">
  import Real from '../../features/quota/AutoPingScheduleModal.svelte'
  let props = $props()
</script>
<Real {...props} />
