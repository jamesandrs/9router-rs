<script lang="ts">
  // App-shell host for the shared dialog queue
  // (shared/lib/alertDialog.ts): renders the queue head through
  // AlertDialog, one dialog at a time. Mounted once in App.svelte
  // next to Toasts; every former window.alert() / confirm() /
  // prompt() site enqueues via showAlertDialog() /
  // showConfirmDialog() / showPromptDialog() instead of owning
  // local dialog state. onClose is the cancel path (notice
  // resolves, confirm false, prompt null); onConfirm answers
  // true / the entered text.
  import AlertDialog from './AlertDialog.svelte'
  import { alertDialogQueue, answerAlertDialog, closeAlertDialog } from '../lib/alertDialog'

  let current = $derived($alertDialogQueue[0] ?? null)
</script>

{#if current}
  {#key current.id}
    <AlertDialog
      isOpen
      kind={current.kind}
      title={current.title}
      message={current.message}
      confirmText={current.confirmLabel}
      cancelText={current.cancelLabel}
      destructive={current.destructive}
      defaultValue={current.kind === 'prompt' ? current.defaultValue : ''}
      validate={current.kind === 'prompt' ? current.validate : undefined}
      onClose={() => closeAlertDialog(current.id)}
      onConfirm={(value) =>
        answerAlertDialog(current.id, current.kind === 'prompt' ? value : true)}
    />
  {/key}
{/if}
