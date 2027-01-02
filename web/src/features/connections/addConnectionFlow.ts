// Which add-connection flow a provider opens: the OAuth sign-in, the
// credential (API key / cookie / keyless-connect) modal, or both buttons.
//
// The catalog is authoritative. The OAuth modal keeps hardcoded id lists
// for the flow *shape* (device code, PKCE, …), and those lists name
// providers the catalog serves as API-key lanes — `glm` is a Coding Plan
// key, yet it sits in the device-code list, so Add Connection opened a
// device sign-in and never offered the key field. A provider the catalog
// declares `apikey` therefore never routes to OAuth, whatever list its id
// appears in; the id lists only decide for providers with no catalog entry
// (OAuth shells reachable by id, custom nodes).

export type AddConnectionFlow = 'oauth' | 'apikey' | 'dual'

export interface AddConnectionCatalogItem {
  category?: string
  authType?: string
  authModes?: string[]
}

/** Provider ids whose only connection flow is an OAuth-style sign-in. */
const OAUTH_PROVIDER_IDS = new Set([
  'antigravity',
  'antigravity-cli',
  'chatgpt',
  'claude',
  'cline',
  'clinepass',
  'codebuddy-cn',
  'codebuddy-intl',
  'codex',
  'commandcode-go',
  'copilot',
  'cursor',
  'free-pi',
  'freebuff',
  'gemini-cli',
  'github',
  'gitlab',
  'grok-cli',
  'iflow',
  'kilocode',
  'kimi',
  'kimi-coding',
  'kimchi',
  'kiro',
  'minimax-code',
  'minimax-code-global',
  'muse',
  'nous',
  'opencode-go',
  'opencode-zen',
  'qoder',
  'qoder-cn',
  'qoder-team',
  'trae',
  'windsurf',
  'workbuddy',
  'xai',
  'xiaomi-mimo',
  'zcode',
  'zed',
  // `glm` is deliberately absent: the catalog serves it as an API-key
  // (Coding Plan key) provider, and listing it here is what sent its
  // Add Connection into a device sign-in.
])

export function isOAuthProviderId(providerId: string): boolean {
  return OAUTH_PROVIDER_IDS.has(providerId)
}

export function addConnectionFlow(
  providerId: string,
  item: AddConnectionCatalogItem | undefined
): AddConnectionFlow {
  const modes = item?.authModes ?? []
  if (modes.includes('oauth') && modes.includes('apikey')) return 'dual'
  if (modes.includes('oauth')) return 'oauth'
  if (modes.includes('apikey')) return 'apikey'

  switch (item?.category) {
    case 'oauth':
      return 'oauth'
    case 'apikey':
    case 'free':
    case 'freeTier':
    case 'webCookie':
    case 'custom':
      // free/freeTier still connect through the credential modal (Ollama
      // Local's keyless opt-in lives there); webCookie pastes a session
      // credential into the same modal.
      return 'apikey'
    default:
      break
  }

  const authType = item?.authType?.toLowerCase().replace(/[-_]/g, '')
  if (authType === 'oauth' || authType === 'oauthdevice') return 'oauth'
  if (authType) return 'apikey'

  return isOAuthProviderId(providerId) ? 'oauth' : 'apikey'
}
