import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'
import { addConnectionFlow } from './addConnectionFlow'

describe('addConnectionFlow', () => {
  it('API-key catalog providers open the key modal, never OAuth', () => {
    // glm sat in the OAuth modal's device-code id list, so its Add
    // Connection opened a device sign-in instead of the Coding Plan
    // key field. The catalog category wins over any id list.
    for (const id of [
      'glm',
      'openai',
      'anthropic',
      'openrouter',
      'gemini',
      'tokenharbor',
      'cf',
      'ollama',
    ]) {
      expect(addConnectionFlow(id, { category: 'apikey', authType: 'apikey' })).toBe('apikey')
    }
  })

  it('OAuth catalog providers open the sign-in', () => {
    for (const id of ['kiro', 'antigravity-cli', 'qoder', 'minimax-code', 'copilot']) {
      expect(addConnectionFlow(id, { category: 'oauth', authType: 'oauth' })).toBe('oauth')
    }
    expect(addConnectionFlow('qoder', { authType: 'oauth-device' })).toBe('oauth')
    // Buddy lanes: WorkBuddy OAuth-only, CodeBuddy dual.
    expect(addConnectionFlow('workbuddy', { category: 'oauth', authModes: ['oauth'] })).toBe(
      'oauth'
    )
    expect(addConnectionFlow('workbuddy', undefined)).toBe('oauth')
    for (const id of ['codebuddy-cn', 'codebuddy-intl']) {
      expect(addConnectionFlow(id, { category: 'oauth', authModes: ['oauth', 'apikey'] })).toBe(
        'dual'
      )
    }
  })

  it('dual authModes offer both, single modes decide alone', () => {
    expect(
      addConnectionFlow('clinepass', { category: 'freeTier', authModes: ['apikey', 'oauth'] })
    ).toBe('dual')
    expect(addConnectionFlow('xai', { category: 'apikey', authModes: ['oauth'] })).toBe('oauth')
    expect(addConnectionFlow('xai', { category: 'oauth', authModes: ['apikey'] })).toBe('apikey')
  })

  it('cookie and keyless-local providers use the credential modal', () => {
    expect(addConnectionFlow('deepseek-web', { category: 'webCookie', authType: 'cookie' })).toBe(
      'apikey'
    )
    expect(addConnectionFlow('ollama-local', { category: 'free', authType: 'none' })).toBe('apikey')
  })

  it('no catalog entry falls back to the known OAuth ids', () => {
    expect(addConnectionFlow('claude', undefined)).toBe('oauth')
    expect(addConnectionFlow('codex', undefined)).toBe('oauth')
    expect(addConnectionFlow('openai-compatible-chat-mine', undefined)).toBe('apikey')
    expect(addConnectionFlow('glm', undefined)).toBe('apikey')
  })
})

describe('add-connection wiring', () => {
  const read = (name: string) => readFileSync(join(__dirname, name), 'utf8')

  it('generic Add buttons dispatch on the flow, not always OAuth', () => {
    for (const name of ['ProviderConnectionsCard.svelte', 'ConnectionAddActions.svelte']) {
      const source = read(name)
      expect(source).toContain('onclick={isOAuth ? onAddOAuth : onAddKey}')
      expect(source).not.toMatch(/\{:else\}\s*<button[^>]*onclick=\{onAddOAuth\}/s)
    }
  })

  it('the OAuth modal refuses API-key-only providers', () => {
    const source = read('ProviderOAuthModal.svelte')
    expect(source).toContain('if (!oauthAllowed) {')
    expect(source.indexOf('if (!oauthAllowed)')).toBeLessThan(source.indexOf('openDeviceOAuth()'))
  })
})
