<script lang="ts">
  import { api, type LoginLockout } from '../../api/client'
  import Badge from '../../shared/ui/Badge.svelte'
  import Button from '../../shared/ui/Button.svelte'
  import { AlertTriangle, ShieldCheck } from 'lucide-svelte'
  import { formatWhen } from './guardrailCatalog'

  interface Props {
    lockouts: LoginLockout[]
    error: string | null
    notice: string | null
    onReload: () => Promise<void>
  }

  let { lockouts, error = $bindable(), notice = $bindable(), onReload }: Props = $props()

  let unlockingIP = $state<string | null>(null)

  async function unlockLockout(ip: string) {
    unlockingIP = ip
    try {
      await api.unlockLoginLockout(ip)
      notice = `Login lockout cleared for ${ip}`
      await onReload()
    } catch (err) {
      error = err instanceof Error ? err.message : String(err)
    } finally {
      unlockingIP = null
    }
  }
</script>

<!-- Login lockouts -->
<div class="space-y-3">
  <div class="flex flex-col gap-1 sm:flex-row sm:items-center sm:justify-between">
    <div class="flex items-center gap-2">
      <AlertTriangle size={16} class="text-text-muted" />
      <h2 class="text-base font-semibold text-text-main">Login lockouts</h2>
    </div>
    <span class="font-code text-xs text-text-subtle">{lockouts.length} locked</span>
  </div>

  {#if lockouts.length === 0}
    <div class="rounded-[10px] border border-border-subtle bg-surface px-3.5 py-3 text-center">
      <p class="inline-flex items-center gap-2 text-sm text-text-muted">
        <ShieldCheck size={15} />
        No active login lockouts.
      </p>
    </div>
  {:else}
    <div class="overflow-hidden rounded-[10px] border border-border-subtle bg-surface">
      <table class="w-full text-sm">
        <thead class="bg-surface-2 text-text-muted">
          <tr>
            <th class="px-2.5 py-2 text-left font-medium">IP</th>
            <th class="px-2.5 py-2 text-left font-medium">Fails</th>
            <th class="px-2.5 py-2 text-left font-medium">Lock level</th>
            <th class="px-2.5 py-2 text-left font-medium">Locked until</th>
            <th class="hidden px-2.5 py-2 text-left font-medium md:table-cell">Last fail</th>
            <th class="px-2.5 py-2"></th>
          </tr>
        </thead>
        <tbody>
          {#each lockouts as row (row.ip)}
            <tr class="border-t border-border-subtle">
              <td class="px-2.5 py-2 font-code text-xs text-text-main">{row.ip}</td>
              <td class="px-2.5 py-2 text-text-muted">{row.fails}</td>
              <td class="px-2.5 py-2">
                <Badge tone={row.lockLevel > 1 ? 'danger' : 'warning'} size="sm">
                  {row.lockLevel}
                </Badge>
              </td>
              <td class="whitespace-nowrap px-2.5 py-2 font-code text-xs text-text-subtle">
                {formatWhen(row.lockUntil)}
              </td>
              <td
                class="hidden whitespace-nowrap px-2.5 py-2 font-code text-xs text-text-subtle md:table-cell"
              >
                {formatWhen(row.lastFailAt)}
              </td>
              <td class="px-2.5 py-2 text-right">
                <Button
                  variant="outline"
                  size="sm"
                  loading={unlockingIP === row.ip}
                  onclick={() => unlockLockout(row.ip)}
                  title={`Clear the login lockout for ${row.ip}`}
                >
                  Unlock
                </Button>
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}
</div>
