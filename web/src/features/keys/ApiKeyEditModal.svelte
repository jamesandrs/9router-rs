<script lang="ts">
  import { untrack } from 'svelte'
  import type { APIKey } from '../../api/client'
  import Button from '../../shared/ui/Button.svelte'
  import Modal from '../../shared/ui/Modal.svelte'
  import { API_KEY_NAME_MAX, API_KEY_NOTE_MAX } from './keyPresentation'

  interface Props {
    editKey: APIKey | null
    onClose: () => void
    onSave: (name: string, note: string) => void
  }

  let { editKey, onClose, onSave }: Props = $props()

  let editName = $state('')
  let editNote = $state('')

  // Seed the fields from the key being edited, once per key opened: later
  // list refreshes must not overwrite edits in progress.
  let seededId = $state<string | null>(null)
  $effect(() => {
    const key = editKey
    if (key && seededId !== key.id) {
      seededId = key.id
      untrack(() => {
        editName = key.name ?? ''
        editNote = key.note ?? ''
      })
    }
    if (!key) seededId = null
  })
</script>

{#if editKey}
  <!-- Edit API Key (#2626): the name and the free-text note the list renders.
     The governance columns stay in the policy modal, and this saves through
     the same partial PUT — an omitted field would be left stored, so the
     note is always sent, empty string included. -->
  <Modal isOpen={!!editKey} title="Edit API Key" {onClose}>
    <div class="flex flex-col gap-3">
      <div class="flex flex-col gap-1.5">
        <label class="text-sm font-medium text-text-main" for="key-name">Key Name</label>
        <input
          id="key-name"
          bind:value={editName}
          placeholder="Production Key"
          maxlength={API_KEY_NAME_MAX}
          class="w-full py-2.5 px-3 text-sm text-text-main bg-surface-2 rounded-[10px] border border-transparent placeholder:text-text-muted/70 focus:outline-none focus:ring-2 focus:ring-brand-500/30 focus:border-brand-500/40 transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out"
        />
      </div>
      <div class="flex flex-col gap-1.5">
        <label class="text-sm font-medium text-text-main" for="key-note">Note</label>
        <textarea
          id="key-note"
          bind:value={editNote}
          rows="3"
          maxlength={API_KEY_NOTE_MAX}
          placeholder="What is this key used for?"
          class="w-full bg-surface-2 border border-border rounded-lg px-3 py-2 text-sm text-text-main placeholder:text-text-muted/70 focus:outline-none focus:border-brand-500/40 resize-y"
        ></textarea>
        <p class="text-xs text-text-muted">{editNote.length}/{API_KEY_NOTE_MAX}</p>
      </div>
      <div class="flex gap-2">
        <Button
          variant="primary"
          fullWidth
          disabled={editName.trim() === ''}
          onclick={() => onSave(editName, editNote)}
        >
          Save
        </Button>
        <Button variant="ghost" fullWidth onclick={onClose}>Cancel</Button>
      </div>
    </div>
  </Modal>
{/if}
