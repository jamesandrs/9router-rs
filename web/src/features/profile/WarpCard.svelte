<script lang="ts">
  import { ArrowLeftRight } from 'lucide-svelte'
  import Card from '../../shared/ui/Card.svelte'
  import WarpPanel from '../settings/WarpPanel.svelte'
</script>

<!-- Warp MASQUE 429 rotation (W3 panel, reachable from
     Settings since 2026-12-29; it previously lived only
     in the unimported legacy SettingsView). -->
<Card id="warp-rotation" padding="md" class="space-y-3 lg:col-span-2">
  <div class="flex items-center gap-2 card-title-row pb-2 border-b border-border">
    <ArrowLeftRight class="w-4 h-4 text-brand-500" />
    <h2 class="text-sm font-bold text-text-main">Warp 429 Rotation</h2>
    <span
      class="font-code text-[10px] text-text-muted bg-surface-2 px-2 py-0.5 rounded border border-border"
    >
      opt-in · fail-closed
    </span>
  </div>
  <!-- WarpPanel saves itself via settings PATCH; keep the
       global save reminder out of its inputs. -->
  <div data-save-hint="off">
    <WarpPanel />
  </div>
</Card>
