<script lang="ts">
  import { Shield } from 'lucide-svelte'
  import Card from '../../shared/ui/Card.svelte'
  import Toggle from '../../shared/ui/Toggle.svelte'
  import { api } from '../../api/client'

  interface Props {
    requireLogin: boolean
    defaultPassword: boolean
    sessionTimeout: string
    onRefresh?: () => void
  }

  let {
    requireLogin = $bindable(),
    defaultPassword,
    sessionTimeout = $bindable(),
    onRefresh,
  }: Props = $props()

  // Password Management State
  let currentPassword = $state('')
  let newPassword = $state('')
  let confirmNewPassword = $state('')
  let isUpdatingPassword = $state(false)
  let passwordSuccessMessage = $state<string | null>(null)
  let passwordErrorMessage = $state<string | null>(null)
  let showPasswordFields = $state(false)
  let showCurrPwd = $state(false)
  let showNewPwd = $state(false)
  let showConfirmPwd = $state(false)

  async function handleUpdatePassword(e: SubmitEvent) {
    e.preventDefault()
    passwordErrorMessage = null
    passwordSuccessMessage = null

    if (newPassword !== confirmNewPassword) {
      passwordErrorMessage = 'Passwords do not match'
      return
    }
    if (newPassword.length < 6) {
      passwordErrorMessage = 'Password must be at least 6 characters'
      return
    }

    isUpdatingPassword = true
    try {
      await api.updateSettings({
        currentPassword,
        newPassword,
      })
      passwordSuccessMessage = 'Password updated successfully!'
      currentPassword = ''
      newPassword = ''
      confirmNewPassword = ''
      showPasswordFields = false
      onRefresh?.()
    } catch (err) {
      passwordErrorMessage = err instanceof Error ? err.message : 'Failed to update password'
    } finally {
      isUpdatingPassword = false
    }
  }

  // closeDbAuth is the single dismissal path for the password modal. Modal
</script>

    <!-- SECTION 2: Security & Master Password -->
    <Card padding="md" class="space-y-3">
      <div class="flex items-center justify-between card-title-row pb-2 border-b border-border">
        <div class="flex items-center gap-2">
          <Shield class="w-4 h-4 text-brand-500" />
          <h2 class="text-sm font-bold text-text-main">Security & Password</h2>
        </div>
      </div>

      <div class="space-y-3 text-xs">
        {#if defaultPassword}
          <p class="rounded-lg border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-[11px] text-text-main">
            Default password still set (<code class="font-mono font-semibold">123456</code>).
            Change it below — non-loopback binds are refused until you do.
          </p>
        {/if}
        <div class="flex items-start justify-between gap-3">
          <div class="min-w-0">
            <p class="font-semibold text-text-main">Require a password</p>
            <p class="text-[11px] text-text-subtle">
              Off means the dashboard opens without a login for anyone who can reach
              this port — a deliberate choice for a box behind a firewall, never for an
              exposed one. Fresh installs start with the default password
              <code class="font-mono text-brand-500">123456</code>.
            </p>
          </div>
          <Toggle
            checked={requireLogin}
            size="sm"
            label="Require a password for the dashboard"
            onChange={(val) => (requireLogin = val)}
          />
        </div>

        <div class="space-y-1 pt-1">
          <label for="session-timeout" class="block font-semibold text-text-main">Session Timeout</label>
          <select
            id="session-timeout"
            bind:value={sessionTimeout}
            class="w-full px-3 py-2 rounded-lg bg-bg border border-border text-xs text-text-main focus:outline-none focus:border-brand-500"
          >
            <option value="15m">15 Minutes</option>
            <option value="1h">1 Hour</option>
            <option value="24h">24 Hours</option>
            <option value="7d">7 Days</option>
            <option value="never">Never (Stay signed in)</option>
          </select>
        </div>

        <!-- Update Password Toggle & Form -->
        <div class="pt-2 border-t border-border/60">
          <button
            type="button"
            onclick={() => (showPasswordFields = !showPasswordFields)}
            class="text-xs font-semibold text-brand-500 hover:opacity-80 cursor-pointer"
          >
            {showPasswordFields ? 'Hide Change Password' : 'Change Master Password'}
          </button>

          {#if showPasswordFields}
            <form onsubmit={handleUpdatePassword} class="space-y-2.5 pt-3" data-save-hint="off">
              {#if passwordErrorMessage}
                <div class="p-2.5 rounded-lg bg-danger/10 border border-danger/20 text-red-600 dark:text-red-400 text-[11px]">
                  {passwordErrorMessage}
                </div>
              {/if}
              {#if passwordSuccessMessage}
                <div class="p-2.5 rounded-lg bg-success/10 border border-success/20 text-success text-[11px]">
                  {passwordSuccessMessage}
                </div>
              {/if}

              <div class="space-y-1">
                <label for="curr-pwd" class="block text-[11px] font-semibold text-text-muted">Current Password</label>
                <div class="relative">
                <input
                  id="curr-pwd"
                  type={showCurrPwd ? "text" : "password"}

                  bind:value={currentPassword}
                  placeholder="123456"
                  class="w-full px-3 py-1.5 rounded-lg bg-bg border border-border text-xs font-mono text-text-main focus:outline-none focus:border-brand-500"
                  required
                />
                <button
                  type="button"
                  onclick={() => (showCurrPwd = !showCurrPwd)}
                  class="absolute inset-y-0 right-0 flex items-center pr-3 text-text-muted hover:text-text-main transition-colors cursor-pointer"
                  aria-label={showCurrPwd ? "Hide password" : "Show password"}
                >
                  <span class="material-symbols-outlined text-[18px]">
                    {showCurrPwd ? "visibility_off" : "visibility"}
                  </span>
                </button>
              </div>
              </div>

              <div class="space-y-1">
                <label for="new-pwd" class="block text-[11px] font-semibold text-text-muted">New Password</label>
                <div class="relative">
                <input
                  id="new-pwd"
                  type={showNewPwd ? "text" : "password"}

                  bind:value={newPassword}
                  placeholder="At least 6 characters"
                  class="w-full px-3 py-1.5 rounded-lg bg-bg border border-border text-xs font-mono text-text-main focus:outline-none focus:border-brand-500"
                  required
                />
                <button
                  type="button"
                  onclick={() => (showNewPwd = !showNewPwd)}
                  class="absolute inset-y-0 right-0 flex items-center pr-3 text-text-muted hover:text-text-main transition-colors cursor-pointer"
                  aria-label={showNewPwd ? "Hide password" : "Show password"}
                >
                  <span class="material-symbols-outlined text-[18px]">
                    {showNewPwd ? "visibility_off" : "visibility"}
                  </span>
                </button>
              </div>
              </div>

              <div class="space-y-1">
                <label for="confirm-pwd" class="block text-[11px] font-semibold text-text-muted">Confirm New Password</label>
                <div class="relative">
                <input
                  id="confirm-pwd"
                  type={showConfirmPwd ? "text" : "password"}

                  bind:value={confirmNewPassword}
                  placeholder="Re-enter new password"
                  class="w-full px-3 py-1.5 rounded-lg bg-bg border border-border text-xs font-mono text-text-main focus:outline-none focus:border-brand-500"
                  required
                />
                <button
                  type="button"
                  onclick={() => (showConfirmPwd = !showConfirmPwd)}
                  class="absolute inset-y-0 right-0 flex items-center pr-3 text-text-muted hover:text-text-main transition-colors cursor-pointer"
                  aria-label={showConfirmPwd ? "Hide password" : "Show password"}
                >
                  <span class="material-symbols-outlined text-[18px]">
                    {showConfirmPwd ? "visibility_off" : "visibility"}
                  </span>
                </button>
              </div>
              </div>

              <button
                type="submit"
                disabled={isUpdatingPassword}
                class="w-full py-2 px-3 rounded-lg bg-brand-500 hover:bg-brand-600 text-white font-semibold text-xs transition cursor-pointer"
              >
                {isUpdatingPassword ? 'Updating...' : 'Update Password'}
              </button>
            </form>
          {/if}
        </div>
      </div>
    </Card>
