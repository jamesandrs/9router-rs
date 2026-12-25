<script lang="ts">
  import Button from '../../shared/ui/Button.svelte'
  import Input from '../../shared/ui/Input.svelte'
  import Modal from '../../shared/ui/Modal.svelte'
  import { api } from '../../api/client'
  import { notifications } from '../../shared/lib/notifications'

  interface Props {
    showVercelModal: boolean
    showCloudflareModal: boolean
    showDenoModal: boolean
    showNetlifyModal: boolean
    vercelForm: { vercelToken: string; projectName: string }
    cloudflareForm: { accountId: string; apiToken: string; projectName: string }
    denoForm: { denoToken: string; orgDomain: string; projectName: string }
    netlifyForm: { netlifyToken: string; projectName: string }
    onRefreshPools: () => Promise<void>
  }

  let {
    showVercelModal = $bindable(),
    showCloudflareModal = $bindable(),
    showDenoModal = $bindable(),
    showNetlifyModal = $bindable(),
    vercelForm = $bindable(),
    cloudflareForm = $bindable(),
    denoForm = $bindable(),
    netlifyForm = $bindable(),
    onRefreshPools,
  }: Props = $props()

  let deploying = $state(false)

  function closeVercelModal() {
    if (deploying) return
    showVercelModal = false
  }

  function closeCloudflareModal() {
    if (deploying) return
    showCloudflareModal = false
  }

  function closeDenoModal() {
    if (deploying) return
    showDenoModal = false
  }

  function closeNetlifyModal() {
    if (deploying) return
    showNetlifyModal = false
  }

  async function handleVercelDeploy() {
    if (!vercelForm.vercelToken.trim()) return
    deploying = true
    try {
      const data = await api.deployVercelRelay({
        vercelToken: vercelForm.vercelToken.trim(),
        projectName: vercelForm.projectName.trim() || undefined,
      })
      await onRefreshPools()
      closeVercelModal()
      notifications.success(`Deployed: ${data.deployUrl || data.proxyUrl || ''}`)
    } catch (err) {
      console.log('Error deploying Vercel relay:', err)
      notifications.error(err instanceof Error ? err.message : 'Deploy failed')
    } finally {
      deploying = false
    }
  }

  async function handleCloudflareDeploy() {
    if (!cloudflareForm.accountId.trim() || !cloudflareForm.apiToken.trim()) return
    deploying = true
    try {
      const data = await api.deployCloudflareRelay({
        accountId: cloudflareForm.accountId.trim(),
        apiToken: cloudflareForm.apiToken.trim(),
        projectName: cloudflareForm.projectName.trim() || undefined,
      })
      await onRefreshPools()
      closeCloudflareModal()
      notifications.success(`Deployed: ${data.deployUrl || data.proxyUrl || ''}`)
    } catch (err) {
      console.log('Error deploying Cloudflare relay:', err)
      notifications.error(err instanceof Error ? err.message : 'Deploy failed')
    } finally {
      deploying = false
    }
  }

  async function handleDenoDeploy() {
    if (!denoForm.denoToken.trim() || !denoForm.orgDomain.trim()) return
    deploying = true
    try {
      const data = await api.deployDenoRelay({
        denoToken: denoForm.denoToken.trim(),
        orgDomain: denoForm.orgDomain.trim(),
        projectName: denoForm.projectName.trim() || undefined,
      })
      await onRefreshPools()
      closeDenoModal()
      notifications.success(`Deployed: ${data.deployUrl || data.proxyUrl || ''}`)
    } catch (err) {
      console.log('Error deploying Deno relay:', err)
      notifications.error(err instanceof Error ? err.message : 'Deploy failed')
    } finally {
      deploying = false
    }
  }

  async function handleNetlifyDeploy() {
    if (!netlifyForm.netlifyToken.trim()) return
    deploying = true
    try {
      const data = await api.deployNetlifyRelay({
        netlifyToken: netlifyForm.netlifyToken.trim(),
        projectName: netlifyForm.projectName.trim() || undefined,
      })
      await onRefreshPools()
      closeNetlifyModal()
      notifications.success(`Deployed: ${data.deployUrl || data.proxyUrl || ''}`)
    } catch (err) {
      console.log('Error deploying Netlify relay:', err)
      notifications.error(err instanceof Error ? err.message : 'Deploy failed')
    } finally {
      deploying = false
    }
  }
</script>

    <Modal isOpen={showVercelModal} title="Deploy Vercel Relay" onClose={closeVercelModal}>
      <div class="flex flex-col gap-3">
        <div class="rounded-lg bg-blue-500/5 border border-blue-500/10 p-3 flex flex-col gap-1.5">
          <p class="text-sm text-text-main font-medium">What is Vercel Relay?</p>
          <p class="text-xs text-text-muted">
            Deploys an edge relay function to Vercel. All AI provider requests will be forwarded
            through Vercel's edge network, masking your real IP from providers.
          </p>
          <ul class="text-xs text-text-muted list-disc pl-4 space-y-0.5">
            <li>
              Your IP is replaced by Vercel's dynamic edge IPs (hundreds of IPs across 20+ global
              regions)
            </li>
            <li>
              Vercel serves millions of apps — providers can't block Vercel IPs without affecting
              legitimate traffic
            </li>
            <li>Free tier: 100GB bandwidth/month, 500K edge invocations</li>
            <li>Deploy multiple relays on different accounts for more IP diversity</li>
          </ul>
        </div>
        <div>
          <Input
            label="Vercel API Token"
            type="password"
            bind:value={vercelForm.vercelToken}
            placeholder="your-vercel-api-token"
          />
          <p class="text-xs text-text-muted mt-1">
            Token is used once for deployment and not stored.
            <a
              href="https://vercel.com/account/tokens"
              target="_blank"
              rel="noopener noreferrer"
              class="text-primary hover:underline"
            >
              Get token →
            </a>
          </p>
        </div>
        <Input
          label="Project Name"
          bind:value={vercelForm.projectName}
          placeholder="my-relay"
          hint="Unique name for your Vercel project. Leave empty for auto-generated name."
        />
        <div class="grid grid-cols-1 gap-2 sm:grid-cols-2">
          <Button
            fullWidth
            onclick={handleVercelDeploy}
            disabled={!vercelForm.vercelToken.trim() || deploying}
          >
            {deploying ? 'Deploying... (may take ~1 min)' : 'Deploy'}
          </Button>
          <Button fullWidth variant="ghost" onclick={closeVercelModal} disabled={deploying}>
            Cancel
          </Button>
        </div>
      </div>
    </Modal>

    <Modal
      isOpen={showCloudflareModal}
      title="Deploy Cloudflare Relay"
      onClose={closeCloudflareModal}
    >
      <div class="flex flex-col gap-3">
        <div class="rounded-lg bg-orange-500/5 border border-orange-500/10 p-3 flex flex-col gap-1.5">
          <p class="text-sm text-text-main font-medium">What is Cloudflare Relay?</p>
          <p class="text-xs text-text-muted">
            Deploys a Cloudflare Worker as a proxy relay. All AI provider requests will be forwarded
            through Cloudflare's global edge network.
          </p>
          <ul class="text-xs text-text-muted list-disc pl-4 space-y-0.5">
            <li>High performance global routing and IP masking via Cloudflare Workers</li>
            <li>Free tier: 100,000 requests per day</li>
            <li>Requires Cloudflare Account ID and a Workers API Token (Edit Workers permission)</li>
          </ul>
          <div class="mt-2 pt-2 border-t border-orange-500/10 text-xs text-text-muted">
            <p class="font-medium text-text-main mb-1">How to generate your API Token:</p>
            <ol class="list-decimal pl-4 space-y-0.5">
              <li>Go to <b>My Profile</b> → <b>API Tokens</b> → <b>Create Token</b></li>
              <li>Scroll down to <b>Custom Token</b> and click <b>Get started</b></li>
              <li>Under <b>Permissions</b>: Account | Workers Scripts | Edit</li>
              <li>
                Under <b>Account Resources</b>: Include | Account | <i>Your Account Name</i>
              </li>
              <li>Click <b>Continue to summary</b> → <b>Create Token</b></li>
            </ol>
          </div>
        </div>
        <Input
          label="Account ID"
          bind:value={cloudflareForm.accountId}
          placeholder="your-cloudflare-account-id"
          hint="Found on the right side of the Cloudflare dashboard overview page."
        />
        <div>
          <Input
            label="API Token"
            type="password"
            bind:value={cloudflareForm.apiToken}
            placeholder="your-cloudflare-api-token"
          />
          <p class="text-xs text-text-muted mt-1">
            Requires "Workers Scripts: Edit" permission.
            <a
              href="https://dash.cloudflare.com/profile/api-tokens"
              target="_blank"
              rel="noopener noreferrer"
              class="text-primary hover:underline"
            >
              Get token →
            </a>
          </p>
        </div>
        <Input
          label="Worker Name"
          bind:value={cloudflareForm.projectName}
          placeholder="my-relay"
          hint="Unique name for your Cloudflare Worker. Leave empty for auto-generated name."
        />
        <div class="grid grid-cols-1 gap-2 sm:grid-cols-2">
          <Button
            fullWidth
            onclick={handleCloudflareDeploy}
            disabled={!cloudflareForm.accountId.trim() ||
              !cloudflareForm.apiToken.trim() ||
              deploying}
          >
            {deploying ? 'Deploying...' : 'Deploy Worker'}
          </Button>
          <Button fullWidth variant="ghost" onclick={closeCloudflareModal} disabled={deploying}>
            Cancel
          </Button>
        </div>
      </div>
    </Modal>

    <Modal isOpen={showDenoModal} title="Deploy Deno Relay" onClose={closeDenoModal}>
      <div class="flex flex-col gap-3">
        <div
          class="rounded-lg bg-black/5 dark:bg-white/5 border border-black/10 dark:border-white/10 p-3 flex flex-col gap-1.5"
        >
          <p class="text-sm text-text-main font-medium">What is Deno Relay?</p>
          <p class="text-xs text-text-muted">
            Deploys a relay worker to Deno Deploy's global edge network. All AI provider requests
            are forwarded through Deno's edge, masking your real IP.
          </p>
          <ul class="text-xs text-text-muted list-disc pl-4 space-y-0.5">
            <li>Deno Deploy v2 runs on a high-performance global edge network</li>
            <li>Free tier: 1M requests & 100GiB outbound traffic per month</li>
            <li>No per-request CPU time limits (unlike Vercel/Cloudflare)</li>
            <li>Support up to 20 active apps & 50 custom domains</li>
            <li>Deploy multiple relays for maximum IP diversity</li>
          </ul>
          <div
            class="mt-2 pt-2 border-t border-black/10 dark:border-white/10 text-xs text-text-muted"
          >
            <p class="font-medium text-text-main mb-1">How to generate API token:</p>
            <ol class="list-decimal pl-4 space-y-0.5">
              <li>Go to <b>console.deno.com</b></li>
              <li>Select your <b>Organization</b> → <b>Settings</b> → <b>Organization Tokens</b></li>
              <li>Create a <b>Organization Token</b> (prefix <b>ddo_</b>)</li>
            </ol>
          </div>
        </div>
        <div>
          <Input
            label="Deno Deploy API Token"
            type="password"
            bind:value={denoForm.denoToken}
            placeholder="ddo_xxxxxxxxxxxxxxxx"
          />
          <p class="text-xs text-text-muted mt-1">
            Token is used once for deployment, not stored. Found in Organization Settings.
          </p>
        </div>
        <Input
          label="Organization Domain"
          bind:value={denoForm.orgDomain}
          placeholder="your-org.deno.net"
          hint="Organization's default domain. Your relay URL will be in the format: https://my-relay.your-org.deno.net"
        />
        <Input
          label="App Name"
          bind:value={denoForm.projectName}
          placeholder="deno-relay"
          hint="Unique app name. Leave empty for auto-generated name."
        />
        <div class="grid grid-cols-1 gap-2 sm:grid-cols-2">
          <Button
            fullWidth
            onclick={handleDenoDeploy}
            disabled={!denoForm.denoToken.trim() || !denoForm.orgDomain.trim() || deploying}
          >
            {deploying ? 'Deploying...' : 'Deploy Relay'}
          </Button>
          <Button fullWidth variant="ghost" onclick={closeDenoModal} disabled={deploying}>
            Cancel
          </Button>
        </div>
      </div>
    </Modal>

    <Modal
      isOpen={showNetlifyModal}
      title="Deploy Netlify Relay"
      onClose={closeNetlifyModal}
    >
      <div class="flex flex-col gap-3">
        <div
          class="rounded-lg bg-black/5 dark:bg-white/5 border border-black/10 dark:border-white/10 p-3 flex flex-col gap-1.5"
        >
          <p class="text-sm text-text-main font-medium">What is Netlify Relay?</p>
          <p class="text-xs text-text-muted">
            Deploys a serverless relay function to Netlify's global edge network. All AI provider
            requests are forwarded through Netlify's edge, masking your real IP.
          </p>
          <ul class="text-xs text-text-muted list-disc pl-4 space-y-0.5">
            <li>
              Runs on Netlify Functions with a streaming response and a 30-second execution limit
            </li>
            <li>Free tier: 125,000 function invocations and 100GB bandwidth per month</li>
            <li>Relay URL format: https://your-site.netlify.app/.netlify/functions/relay</li>
            <li>Deploy multiple relays on different accounts for more IP diversity</li>
          </ul>
          <div
            class="mt-2 pt-2 border-t border-black/10 dark:border-white/10 text-xs text-text-muted"
          >
            <p class="font-medium text-text-main mb-1">How to generate API token:</p>
            <ol class="list-decimal pl-4 space-y-0.5">
              <li>Go to <b>User Settings</b> → <b>Applications</b> → <b>Personal access tokens</b></li>
              <li>Select <b>New access token</b> and generate a token</li>
              <li>Copy the token — you won't see it again after leaving the page</li>
            </ol>
          </div>
        </div>
        <div>
          <Input
            label="Netlify API Token"
            type="password"
            bind:value={netlifyForm.netlifyToken}
            placeholder="nfp_xxxxxxxxxxxxxxxx"
          />
          <p class="text-xs text-text-muted mt-1">Token is used once for deployment, not stored.</p>
        </div>
        <Input
          label="Site Name"
          bind:value={netlifyForm.projectName}
          placeholder="netlify-relay"
          hint="Unique site name (lowercase letters, numbers, hyphens). Your relay URL will be https://site-name.netlify.app/.netlify/functions/relay"
        />
        <div class="grid grid-cols-1 gap-2 sm:grid-cols-2">
          <Button
            fullWidth
            onclick={handleNetlifyDeploy}
            disabled={!netlifyForm.netlifyToken.trim() || deploying}
          >
            {deploying ? 'Deploying...' : 'Deploy Relay'}
          </Button>
          <Button fullWidth variant="ghost" onclick={closeNetlifyModal} disabled={deploying}>
            Cancel
          </Button>
        </div>
      </div>
    </Modal>
