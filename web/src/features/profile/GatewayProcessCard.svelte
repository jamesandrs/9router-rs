<script lang="ts">
  import { showAlertDialog, showConfirmDialog, showPromptDialog } from '../../shared/lib/alertDialog'
  import { RefreshCw } from 'lucide-svelte'
  import Card from '../../shared/ui/Card.svelte'
  import { api } from '../../api/client'

  let isRestarting = $state(false)

  async function handleRestartGateway() {
    if (
      !(
        await showConfirmDialog('Restart the gateway process? Every in-flight request is dropped.', {
          title: 'Restart gateway',
          confirmLabel: 'Restart',
          destructive: true,
        })
      )
    )
      return
    const answer = await showPromptDialog('Type "RESTART" to confirm:', {
      title: 'Restart gateway',
      confirmLabel: 'Restart',
      destructive: true,
      validate: (value) => (value === 'RESTART' ? null : 'Type "RESTART" to confirm.'),
    })
    if (answer !== 'RESTART') return
    isRestarting = true
    try {
      await api.restartGateway()
    } catch (err) {
      isRestarting = false
      await showAlertDialog(`Failed to restart: ${err instanceof Error ? err.message : String(err)}`)
      return
    }
    // The listener closes, then a replacement process takes the port. Give the
    // drain a moment, then poll an authenticated endpoint: a 200 means the new
    // process is serving, so reload instead of leaving a dead page.
    await new Promise((resolve) => setTimeout(resolve, 2000))
    for (let attempt = 0; attempt < 30; attempt++) {
      try {
        await api.getDatabaseStats()
        window.location.reload()
        return
      } catch {
        await new Promise((resolve) => setTimeout(resolve, 1000))
      }
    }
    isRestarting = false
    await showAlertDialog('The gateway did not answer after a restart. Check the process log.')
  }
</script>

    <!-- Gateway process -->
    <Card id="gateway-process" padding="md" class="space-y-3">
      <div class="flex items-center gap-2 card-title-row pb-2 border-b border-border">
        <RefreshCw class="w-4 h-4 text-brand-500" />
        <h2 class="text-sm font-bold text-text-main">Gateway Process</h2>
      </div>
      <p class="text-xs text-text-muted leading-relaxed">
        Restart the gateway binary in place. In-flight requests are dropped and the dashboard reconnects once the
        replacement is listening. Docker containers exit and come back only when their restart policy allows it.
      </p>
      <button
        type="button"
        onclick={handleRestartGateway}
        disabled={isRestarting}
        class="flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-brand-500/10 hover:bg-brand-500/20 border border-brand-500/30 text-xs text-brand-500 font-semibold transition cursor-pointer disabled:opacity-50"
      >
        <RefreshCw class="w-3.5 h-3.5 {isRestarting ? 'animate-spin' : ''}" />
        <span>{isRestarting ? 'Restarting...' : 'Restart Gateway'}</span>
      </button>
    </Card>
