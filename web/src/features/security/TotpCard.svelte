<script lang="ts">
  import { api, type TotpSetupResponse, type TotpStatus } from '../../api/client'
  import Badge from '../../shared/ui/Badge.svelte'
  import Button from '../../shared/ui/Button.svelte'
  import Card from '../../shared/ui/Card.svelte'
  import Input from '../../shared/ui/Input.svelte'
  import { KeyRound } from 'lucide-svelte'

  interface Props {
    totp: TotpStatus | null
    error: string | null
    notice: string | null
    onReload: () => Promise<void>
  }

  let { totp, error = $bindable(), notice = $bindable(), onReload }: Props = $props()

  // TOTP second factor (issue #2663). The setup response — secret, otpauth
  // URL, backup codes — is shown exactly once and never leaves this card.
  let totpSetup = $state<TotpSetupResponse | null>(null)
  let totpEnableCode = $state('')
  let totpDisableCode = $state('')
  let isTotpBusy = $state(false)

  // TOTP second factor: setup is two-step — the pending secret and backup
  // codes are shown once here, and nothing is enforced until `enable` proves
  // a code from the authenticator.
  async function startTotpSetup() {
    isTotpBusy = true
    error = null
    try {
      const res = await api.totpAction('setup')
      if (!res.success || !res.setup) {
        error = res.error || 'Could not start setup'
        return
      }
      totpSetup = res.setup
      totpEnableCode = ''
    } finally {
      isTotpBusy = false
    }
  }

  async function confirmTotpEnable() {
    if (!totpEnableCode.trim() || isTotpBusy) return
    isTotpBusy = true
    error = null
    try {
      const res = await api.totpAction('enable', totpEnableCode.trim())
      if (!res.success) {
        error = res.error || 'Invalid authenticator code'
        return
      }
      totpSetup = null
      totpEnableCode = ''
      notice = 'Two-factor authentication is on. Store the backup codes somewhere safe.'
      await onReload()
    } finally {
      isTotpBusy = false
    }
  }

  async function disableTotp() {
    if (!totpDisableCode.trim() || isTotpBusy) return
    isTotpBusy = true
    error = null
    try {
      const res = await api.totpAction('disable', totpDisableCode.trim())
      if (!res.success) {
        error = res.error || 'Invalid authenticator or backup code'
        return
      }
      totpDisableCode = ''
      notice = 'Two-factor authentication is off.'
      await onReload()
    } finally {
      isTotpBusy = false
    }
  }

  function discardTotpSetup() {
    // A discarded setup leaves only the pending secret on the server; nothing
    // was enforced, so the card returns to its previous state.
    totpSetup = null
    totpEnableCode = ''
  }
</script>

<!-- Two-factor authentication (issue #2663) -->
<Card
  title="Two-factor authentication"
  subtitle="TOTP second factor for dashboard login"
  padding="md"
  elev
>
  {#snippet icon()}
    <KeyRound size={16} />
  {/snippet}
  {#snippet action()}
    {#if totp}
      <Badge tone={totp.enabled ? 'success' : 'neutral'} dot>
        {totp.enabled ? 'Enabled' : 'Disabled'}
      </Badge>
    {/if}
  {/snippet}

  <div class="space-y-3">
    {#if totpSetup}
      <div class="space-y-3">
        <p class="text-xs leading-relaxed text-text-muted">
          Scan the URI with your authenticator app (SHA1, 6 digits, 30 s), then confirm with a
          6-digit code. Nothing is enforced until you enable it.
        </p>
        <div class="space-y-1">
          <p class="text-xs font-medium text-text-main">Secret</p>
          <p
            class="font-code text-xs text-text-main bg-surface-2 rounded-[10px] px-2 py-1.5 break-all select-all"
          >
            {totpSetup.secret}
          </p>
        </div>
        <div class="space-y-1">
          <p class="text-xs font-medium text-text-main">otpauth URI</p>
          <p
            class="font-code text-xs text-text-muted bg-surface-2 rounded-[10px] px-2 py-1.5 break-all select-all"
          >
            {totpSetup.otpauthUrl}
          </p>
        </div>
        <div class="space-y-1">
          <p class="text-xs font-medium text-text-main">Backup codes — shown once</p>
          <div
            class="grid grid-cols-2 gap-x-4 gap-y-0.5 font-code text-xs text-text-main bg-surface-2 rounded-[10px] px-2 py-1.5"
          >
            {#each totpSetup.backupCodes as bc (bc)}
              <span>{bc}</span>
            {/each}
          </div>
        </div>
        <Input
          id="totp-enable-code"
          label="Authenticator code"
          placeholder="6-digit code"
          bind:value={totpEnableCode}
        />
        <div class="flex gap-2">
          <Button
            variant="primary"
            size="sm"
            disabled={!totpEnableCode.trim() || isTotpBusy}
            onclick={confirmTotpEnable}
          >
            Enable
          </Button>
          <Button variant="ghost" size="sm" disabled={isTotpBusy} onclick={discardTotpSetup}>
            Cancel
          </Button>
        </div>
      </div>
    {:else if totp?.enabled}
      <div class="space-y-2 border-t border-border-subtle pt-3">
        <p class="text-xs text-text-muted">
          Password login now asks for an authenticator code. Backup codes left:
          {totp.backupCodesRemaining}.
        </p>
        <Input
          id="totp-disable-code"
          label="Turn off"
          type="password"
          placeholder="6-digit code or backup code"
          bind:value={totpDisableCode}
        />
        <Button
          variant="danger"
          size="sm"
          disabled={!totpDisableCode.trim() || isTotpBusy}
          onclick={disableTotp}
        >
          Disable two-factor
        </Button>
      </div>
    {:else if totp}
      <p class="text-xs leading-relaxed text-text-muted">
        Add a second factor to dashboard login. Setup shows a secret for your authenticator app plus
        10 single-use backup codes; a wrong code then keeps the session closed.
      </p>
      <Button variant="primary" size="sm" disabled={isTotpBusy} onclick={startTotpSetup}>
        Set up 2FA
      </Button>
    {:else}
      <p class="text-sm text-text-muted">Two-factor status unavailable.</p>
    {/if}
  </div>
</Card>
