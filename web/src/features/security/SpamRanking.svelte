<script lang="ts">
  import { untrack } from 'svelte'
  import { api, type SpamPeriod, type SpamRankingResponse } from '../../api/client'
  import Badge from '../../shared/ui/Badge.svelte'
  import Button from '../../shared/ui/Button.svelte'
  import ConfirmModal from '../../shared/ui/ConfirmModal.svelte'
  import { RefreshCw, ShieldCheck } from 'lucide-svelte'
  import { SPAM_PERIODS, formatWhen, spamStatusTone } from './guardrailCatalog'

  interface Props {
    notice: string | null
  }

  let { notice = $bindable() }: Props = $props()

  // Spam ranking (issue #2661): per-IP ranking over a selectable window, the
  // recent per-request capture log (masked keys only), and the blocklist.
  let spamPeriod = $state<SpamPeriod>('7d')
  let spam = $state<SpamRankingResponse | null>(null)
  let spamLoading = $state(false)
  let spamError = $state<string | null>(null)
  let blockingIP = $state<string | null>(null)
  let unblockingIP = $state<string | null>(null)
  let pendingBlockIP = $state<string | null>(null)
  let pendingBlockCountry = $state('')

  async function loadSpam(period: SpamPeriod = spamPeriod) {
    spamLoading = true
    spamError = null
    try {
      spamPeriod = period
      spam = await api.getSpamRanking(period)
    } catch (err) {
      spamError = err instanceof Error ? err.message : String(err)
    } finally {
      spamLoading = false
    }
  }

  async function blockIP(ip: string, country: string) {
    blockingIP = ip
    spamError = null
    try {
      await api.blockIP(ip, country, 'Blocked from spam ranking')
      pendingBlockIP = null
      notice = `${ip} is blacklisted — its requests are refused with 403.`
      await loadSpam()
    } catch (err) {
      spamError = err instanceof Error ? err.message : String(err)
    } finally {
      blockingIP = null
    }
  }

  async function unblockIP(ip: string) {
    unblockingIP = ip
    spamError = null
    try {
      await api.unblockIP(ip)
      notice = `${ip} removed from the blocklist.`
      await loadSpam()
    } catch (err) {
      spamError = err instanceof Error ? err.message : String(err)
    } finally {
      unblockingIP = null
    }
  }

  function isBlocked(ip: string): boolean {
    return (spam?.blocked ?? []).some((entry) => entry.ip === ip)
  }

  // Initial read only; period changes reload through the select's onchange.
  // Untracked so the period state loadSpam reads cannot retrigger this.
  $effect(() => {
    untrack(() => loadSpam())
  })
</script>

<!-- Spam ranking -->
<div class="space-y-3">
  <div class="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
    <div>
      <h2 class="text-base font-semibold text-text-main">Spam ranking</h2>
      <p class="mt-0.5 text-sm text-text-muted">
        Client IPs ranked by request volume and error/429 rate. Blocked IPs are refused with 403
        before any provider call.
      </p>
    </div>
    <div class="flex items-center gap-2">
      <select
        bind:value={spamPeriod}
        aria-label="Ranking period"
        onchange={() => loadSpam()}
        class="rounded-[10px] border border-border bg-surface px-3 py-2 text-sm text-text-main focus:outline-none focus:ring-2 focus:ring-brand-500/40 cursor-pointer"
      >
        {#each SPAM_PERIODS as option (option.id)}
          <option value={option.id}>{option.label}</option>
        {/each}
      </select>
      <Button
        variant="outline"
        size="md"
        loading={spamLoading}
        onclick={() => loadSpam()}
        title="Reload the spam ranking"
      >
        <RefreshCw size={15} />
        Refresh
      </Button>
    </div>
  </div>

  {#if spamError}
    <div
      class="rounded-[10px] border border-error/40 bg-error/10 px-3.5 py-3 text-sm text-error"
      role="alert"
    >
      {spamError}
    </div>
  {/if}

  {#if spam}
    <div class="flex flex-wrap items-center gap-1.5">
      <Badge tone="outline" size="sm">{spam.totals.requests} requests</Badge>
      <Badge tone={spam.totals.errors > 0 ? 'danger' : 'outline'} size="sm">
        {spam.totals.errors} errors
      </Badge>
      <Badge tone={spam.totals.rate429 > 0 ? 'warning' : 'outline'} size="sm">
        {spam.totals.rate429} × 429
      </Badge>
      <span class="font-code text-[10px] text-text-subtle">
        {spam.totals.uniqueIps} IPs · {spam.totals.uniqueKeys} keys
      </span>
    </div>
  {/if}

  {#if spam && spam.byIp.length === 0}
    <div class="rounded-[10px] border border-border-subtle bg-surface px-3.5 py-3 text-center">
      <p class="inline-flex items-center gap-2 text-sm text-text-muted">
        <ShieldCheck size={15} />
        No requests captured in this window yet.
      </p>
    </div>
  {:else if spam && spam.byIp.length > 0}
    <div class="overflow-hidden rounded-[10px] border border-border-subtle bg-surface">
      <table class="w-full text-sm">
        <thead class="bg-surface-2 text-text-muted">
          <tr>
            <th class="px-2.5 py-2 text-left font-medium">#</th>
            <th class="px-2.5 py-2 text-left font-medium">Client IP</th>
            <th class="px-2.5 py-2 text-left font-medium">Requests</th>
            <th class="px-2.5 py-2 text-left font-medium">Errors</th>
            <th class="hidden px-2.5 py-2 text-left font-medium md:table-cell">429s</th>
            <th class="hidden px-2.5 py-2 text-left font-medium lg:table-cell">Keys</th>
            <th class="hidden px-2.5 py-2 text-left font-medium md:table-cell">Last seen</th>
            <th class="px-2.5 py-2"></th>
          </tr>
        </thead>
        <tbody>
          {#each spam.byIp as row (row.ip)}
            <tr class="border-t border-border-subtle">
              <td class="px-2.5 py-2 font-code text-xs text-text-subtle">{row.rank}</td>
              <td class="px-2.5 py-2 font-code text-xs text-text-main">
                {#if row.flag}<span class="mr-1">{row.flag}</span>{/if}{row.ip}
              </td>
              <td class="px-2.5 py-2 text-text-muted">{row.requests}</td>
              <td class="px-2.5 py-2">
                <Badge tone={row.errors > 0 ? 'danger' : 'neutral'} size="sm">{row.errors}</Badge>
              </td>
              <td class="hidden px-2.5 py-2 md:table-cell">
                <Badge tone={row.rate429 > 0 ? 'warning' : 'neutral'} size="sm">
                  {row.rate429}
                </Badge>
              </td>
              <td class="hidden px-2.5 py-2 font-code text-xs text-text-subtle lg:table-cell">
                <span class="block max-w-[220px] truncate" title={row.keys.join(', ')}>
                  {row.keys.join(', ')}
                </span>
              </td>
              <td
                class="hidden whitespace-nowrap px-2.5 py-2 font-code text-xs text-text-subtle md:table-cell"
              >
                {formatWhen(row.lastSeen)}
              </td>
              <td class="px-2.5 py-2 text-right">
                {#if isBlocked(row.ip)}
                  <Badge tone="danger" size="sm">Blocked</Badge>
                {:else}
                  <Button
                    variant="outline"
                    size="sm"
                    loading={blockingIP === row.ip}
                    onclick={() => {
                      pendingBlockIP = row.ip
                      pendingBlockCountry = row.country === 'unknown' ? '' : row.country
                    }}
                    title={`Blacklist ${row.ip} — its requests are refused with 403`}
                  >
                    Block
                  </Button>
                {/if}
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}

  <!-- Recent per-request log -->
  {#if spam && spam.recent.length > 0}
    <div class="overflow-hidden rounded-[10px] border border-border-subtle bg-surface">
      <table class="w-full text-sm">
        <thead class="bg-surface-2 text-text-muted">
          <tr>
            <th class="px-2.5 py-2 text-left font-medium">When</th>
            <th class="px-2.5 py-2 text-left font-medium">Client IP</th>
            <th class="px-2.5 py-2 text-left font-medium">Key</th>
            <th class="px-2.5 py-2 text-left font-medium">Status</th>
          </tr>
        </thead>
        <tbody>
          {#each spam.recent as row (row.timestamp + row.clientIp + row.apiKeyMasked)}
            <tr class="border-t border-border-subtle">
              <td class="whitespace-nowrap px-2.5 py-2 font-code text-xs text-text-subtle">
                {formatWhen(row.timestamp)}
              </td>
              <td class="px-2.5 py-2 font-code text-xs text-text-main">
                {#if row.flag}<span class="mr-1">{row.flag}</span>{/if}{row.clientIp}
              </td>
              <td class="px-2.5 py-2 font-code text-xs text-text-muted">{row.apiKeyMasked}</td>
              <td class="px-2.5 py-2">
                <Badge tone={spamStatusTone(row.status, row.statusCode)} size="sm">
                  {row.statusCode || row.status}
                </Badge>
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}

  <!-- Blocklist -->
  {#if spam && spam.blocked.length > 0}
    <div class="overflow-hidden rounded-[10px] border border-border-subtle bg-surface">
      <table class="w-full text-sm">
        <thead class="bg-surface-2 text-text-muted">
          <tr>
            <th class="px-2.5 py-2 text-left font-medium">Blacklisted IP</th>
            <th class="hidden px-2.5 py-2 text-left font-medium md:table-cell">Blocked at</th>
            <th class="hidden px-2.5 py-2 text-left font-medium md:table-cell">By</th>
            <th class="px-2.5 py-2"></th>
          </tr>
        </thead>
        <tbody>
          {#each spam.blocked as entry (entry.ip)}
            <tr class="border-t border-border-subtle">
              <td class="px-2.5 py-2 font-code text-xs text-text-main">{entry.ip}</td>
              <td
                class="hidden whitespace-nowrap px-2.5 py-2 font-code text-xs text-text-subtle md:table-cell"
              >
                {formatWhen(entry.blockedAt)}
              </td>
              <td class="hidden px-2.5 py-2 text-xs text-text-muted md:table-cell">
                {entry.blockedBy || 'dashboard'}
              </td>
              <td class="px-2.5 py-2 text-right">
                <Button
                  variant="outline"
                  size="sm"
                  loading={unblockingIP === entry.ip}
                  onclick={() => unblockIP(entry.ip)}
                  title={`Remove ${entry.ip} from the blocklist`}
                >
                  Unblock
                </Button>
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}
</div>

<ConfirmModal
  isOpen={!!pendingBlockIP}
  title="Blacklist IP"
  message={
    pendingBlockIP
      ? `Blacklist ${pendingBlockIP}? Every request from it is refused with 403 before any provider call — including through tunnels and proxies, while dashboard access stays open.`
      : ''
  }
  confirmText="Block"
  variant="danger"
  loading={blockingIP !== null}
  onClose={() => (pendingBlockIP = null)}
  onConfirm={() => {
    if (pendingBlockIP) blockIP(pendingBlockIP, pendingBlockCountry)
  }}
/>
