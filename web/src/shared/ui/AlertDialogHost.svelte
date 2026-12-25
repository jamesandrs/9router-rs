<script lang="ts">
  // App-shell host for the shared alert-dialog queue
  // (shared/lib/alertDialog.ts): renders the queue head through
  // AlertDialog, one notice at a time. Mounted once in App.svelte
  // next to Toasts; every former window.alert() site enqueues via
  // showAlertDialog() instead of owning local dialog state.
  import AlertDialog from './AlertDialog.svelte'
  import { alertDialogQueue, closeAlertDialog } from '../lib/alertDialog'

  let current = $derived($alertDialogQueue[0] ?? null)
</script>

{#if current}
  {#key current.id}
    <AlertDialog
      isOpen
      title={current.title}
      message={current.message}
      onClose={() => closeAlertDialog(current.id)}
    />
  {/key}
{/if}
