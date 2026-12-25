<script lang="ts">
  import { Download, Laptop, Upload } from 'lucide-svelte'
  import Card from '../../shared/ui/Card.svelte'

  interface Props {
    isDownloadingBackup: boolean
    isImportingBackup: boolean
    onDownloadBackup: () => void
    onFileSelected: (e: Event) => void
  }

  let { isDownloadingBackup, isImportingBackup, onDownloadBackup, onFileSelected }: Props = $props()

  let fileInput: HTMLInputElement | null = $state(null)
</script>

    <!-- SECTION 1: Runtime Storage -->
    <Card padding="md" class="space-y-3">
      <div class="flex items-center justify-between card-title-row pb-2 border-b border-border">
        <div class="flex items-center gap-2">
          <Laptop class="w-4 h-4 text-brand-500" />
          <h2 class="text-sm font-bold text-text-main">Runtime Storage</h2>
        </div>
        <span class="text-[10px] font-mono font-bold px-2 py-0.5 rounded bg-success/10 text-success border border-success/20">
          Server managed
        </span>
      </div>

      <div class="space-y-2 text-xs">
        <div class="p-3 rounded-lg bg-bg border border-border space-y-1">
          <div class="text-[10px] text-text-subtle uppercase font-mono tracking-wider font-semibold">
            Default Database Location
          </div>
          <div class="font-mono text-xs text-text-main font-semibold">
            ~/.9router/db/data.sqlite
          </div>
          <div class="text-[11px] text-text-muted pt-1">
            The Go server opens the configured SQLite database in WAL mode. DB_PATH or DATA_DIR may select a different location.
          </div>
          <div class="text-[11px] text-text-subtle pt-1">
            The native server does not run upstream's versioned schema migration. A new empty database must be initialized with a compatible upstream schema before use.
          </div>
          <div class="text-[11px] text-text-subtle pt-1">
            Backups are dashboard-data payloads, not a byte-for-byte copy of the live SQLite file.
          </div>
        </div>

        <div class="flex items-center gap-2 pt-1">
          <button
            type="button"
            onclick={onDownloadBackup}
            disabled={isDownloadingBackup || isImportingBackup}
            class="flex-1 py-2 px-3 rounded-lg bg-surface-2 hover:bg-surface-3 border border-border text-xs font-semibold text-text-main transition cursor-pointer flex items-center justify-center gap-1.5"
          >
            <Download class="w-3.5 h-3.5 text-brand-500" />
            <span>Download Backup</span>
          </button>

          <input
            type="file"
            data-save-hint="off"
            accept=".zip,.json,application/zip,application/json"
            bind:this={fileInput}
            onchange={onFileSelected}
            class="hidden"
          />

          <button
            type="button"
            onclick={() => fileInput?.click()}
            disabled={isImportingBackup || isDownloadingBackup}
            class="flex-1 py-2 px-3 rounded-lg bg-surface-2 hover:bg-surface-3 border border-border text-xs font-semibold text-text-main transition cursor-pointer flex items-center justify-center gap-1.5"
          >
            <Upload class="w-3.5 h-3.5 text-text-muted" />
            <span>Import Backup</span>
          </button>
        </div>
      </div>
    </Card>
