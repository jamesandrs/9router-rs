<script lang="ts">
  import Button from '../../shared/ui/Button.svelte'
  interface Props {
    isOpenDesign: boolean
    openDesignSignIn: 'idle' | 'starting' | 'waiting' | 'signed-in' | 'error'
    openDesignSignedInAs: string
    openDesignAuthUrl: string
    openDesignUserCode: string
    openDesignSignInError: string
    formOpenDesignControlKey: string
    labelCls: string
    inputCls: string
    onStartOpenDesignSignIn: () => void
  }
  let {
    isOpenDesign,
    openDesignSignIn,
    openDesignSignedInAs,
    openDesignAuthUrl,
    openDesignUserCode,
    openDesignSignInError,
    formOpenDesignControlKey = $bindable(''),
    labelCls,
    inputCls,
    onStartOpenDesignSignIn,
  }: Props = $props()
</script>

{#if isOpenDesign}
  <div>
    <span class={labelCls}>Account sign-in</span>
    {#if openDesignSignIn === 'signed-in'}
      <p class="text-xs text-success break-words">
        Signed in{openDesignSignedInAs ? ` as ${openDesignSignedInAs}` : ''} — the connection was
        created with the runtime key, and the control key is stored in provider-specific data. Close
        this dialog to finish.
      </p>
    {:else if openDesignSignIn === 'waiting'}
      <p class="text-xs text-text-muted">
        Waiting for approval. Open
        <a
          href={openDesignAuthUrl}
          target="_blank"
          rel="noopener noreferrer"
          class="text-primary underline"
        >
          the activation page
        </a>
        {#if openDesignUserCode}
          and enter code <span class="font-mono text-text-main">{openDesignUserCode}</span>
        {/if}.
      </p>
    {:else}
      <p class="text-xs text-text-muted mb-2">
        The vendor console only shows the runtime key. Sign in here to obtain the control key
        (vela_ctrl_…) for the Design Plan allowance read in one step.
      </p>
      <Button
        variant="secondary"
        size="sm"
        loading={openDesignSignIn === 'starting'}
        disabled={openDesignSignIn === 'starting'}
        onclick={() => void onStartOpenDesignSignIn()}
      >
        Sign in with OpenDesign
      </Button>
    {/if}
    {#if openDesignSignIn === 'error'}
      <p class="text-xs text-red-500 break-words mt-1">
        {openDesignSignInError || 'Sign-in failed.'} You can still paste the control key below.
      </p>
    {/if}
  </div>
  <div>
    <label for="connOpenDesignControlKey" class={labelCls}>
      Control key <span class="text-text-muted text-xs font-normal">(vela_ctrl_…)</span>
    </label>
    <input
      id="connOpenDesignControlKey"
      type="text"
      bind:value={formOpenDesignControlKey}
      placeholder="vela_ctrl_live_…"
      class="{inputCls} font-mono"
    />
    <p class="text-xs text-text-muted mt-1">
      Account sign-in key for the Design Plan allowance read. It never touches model traffic; it is
      stored in provider-specific data only.
    </p>
  </div>
{/if}
