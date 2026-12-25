<script lang="ts">
  import Modal from '../../shared/ui/Modal.svelte'
  import Button from '../../shared/ui/Button.svelte'
  import Input from '../../shared/ui/Input.svelte'

  interface Props {
    dbAuthOpen: boolean
    dbPassword: string
    pendingImportFile: File | null
    isDownloadingBackup: boolean
    isImportingBackup: boolean
    onClose: () => void
    onDownload: () => Promise<void>
    onImport: () => Promise<void>
  }

  let {
    dbAuthOpen,
    dbPassword = $bindable(),
    pendingImportFile,
    isDownloadingBackup,
    isImportingBackup,
    onClose,
    onDownload,
    onImport,
  }: Props = $props()
</script>

    <Modal
      isOpen={dbAuthOpen}
      onClose={onClose}
      title={pendingImportFile ? 'Confirm Import' : 'Confirm Download'}
      size="sm"
    >
      <div class="space-y-3" data-save-hint="off">
        <p class="text-text-muted">
          {pendingImportFile
            ? `Import "${pendingImportFile.name}"? This will overwrite existing server data.`
            : 'Download a full backup of the dashboard database (.json file)?'}
        </p>
        <Input
          type="password"
          label="Dashboard password"
          placeholder="Enter password to authorize"
          bind:value={dbPassword}
        />
      </div>
      {#snippet footer()}
        <Button variant="ghost" onclick={onClose} disabled={isImportingBackup || isDownloadingBackup}>
          Cancel
        </Button>
        <Button
          variant="primary"
          onclick={() => (pendingImportFile ? onImport() : onDownload())}
          loading={isImportingBackup || isDownloadingBackup}
        >
          {pendingImportFile ? 'Import' : 'Download'}
        </Button>
      {/snippet}
    </Modal>
