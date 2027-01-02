// Single source for provider artwork resolution: the alias map, the
// shipped-SVG set, and getIconPath. App.svelte (initial chunk) and
// features/connections/types.ts both import from here — this module
// only depends on the light catalog in ./providers, never the static
// model catalog, so the initial chunk stays small.
import { PROVIDER_CATALOG, PROVIDER_CATALOG_MAP } from './providers'

// Artwork is filed under another provider's id only when no exact asset
// exists for the spelling: legacy/prefix spellings of a shipped mark
// (`ag`/`agy`/`antigravity-cli` — historical log labels only, the lane
// is removed — `qd`, `gh`, `cf`, `kc`, `kr`, `oc`, `mmc`,
// `mmg`), a seat that shares another brand (`chatgpt`, `zcode`, `zai-search`,
// `qoder-team`, `cowork`), and CLI-tool ids filed under their asset name
// (`devin`, `grok-build`, `kilo`). Where an exact asset ships — `qoder-cn`,
// `ollama-local`, `minimax-cn`, `minimax-code`, `github`, `kilo-gateway`,
// `opencode-zen`, and every model-publisher id in PROVIDER_ID_TO_ALIAS that
// has one — the exact file wins and no alias may shadow it. The alias
// spellings also ship as files (copies of their target) so a direct request
// for `gh.svg`/`qd.svg`/`cf.svg` from a stale bundle resolves too.
export const ICON_ALIASES: Record<string, string> = {
  'antigravity-cli': 'antigravity',
  antigravity: 'antigravity',
  ag: 'antigravity',
  agy: 'antigravity',
  chatgpt: 'openai',
  'zai-search': 'glm',
  zcode: 'glm',
  qd: 'qoder',
  qdcn: 'qoder-cn',
  'qoder-team': 'qoder',
  qdteam: 'qoder',
  gh: 'copilot',
  'github-copilot': 'copilot',
  cf: 'cloudflare-ai',
  cloudflare: 'cloudflare-ai',
  kc: 'kilocode',
  kr: 'kiro',
  oc: 'opencode',
  ocz: 'opencode-zen',
  kgw: 'kilo-gateway',
  mmc: 'minimax-code',
  mmg: 'minimax-code-global',
  'ollama-cloud': 'ollama',
  devin: 'devin-cli',
  'grok-build': 'grok-cli',
  kilo: 'kilocode',
  cowork: 'claude',
  wb: 'workbuddy',
}

// Every `.svg` shipped under `public/providers/`: the 17 catalog providers,
// the 29 CLI tools, and every model-publisher id with an exact reference
// asset (PNGs embedded as SVG data-URI wrappers, real SVGs copied as-is),
// plus the generic compatible-node glyphs and the alias copies above.
// `providerIcons.test.ts` pins this set against the directory, so a file
// added or dropped without updating the set fails there instead of 404ing.
export const SHIPPED_SVG_ICONS = new Set([
  'agnes',
  'alicode',
  'alicode-intl',
  'alims-intl',
  'alitp-intl',
  'amp',
  'anthropic',
  'anthropic-m',
  'antigravity',
  'api-airforce',
  'assemblyai',
  'atmorouter',
  'atria',
  'aws-polly',
  'azure',
  'bai',
  'baidu',
  'bazaarlink',
  'bedrock',
  'bedrock-xai',
  'black-forest-labs',
  'blackbox',
  'bluesminds',
  'byteplus',
  'cartesia',
  'cerebras',
  'cf',
  'chutes',
  'claude',
  'cline',
  'clinepass',
  'cloudflare-ai',
  'codewhale',
  'codex',
  'cohere',
  'comfyui',
  'commandcode',
  'commandcode-go',
  'commandcode-goat',
  'continue',
  'copilot',
  'coqui',
  'crush',
  'cursor',
  'dahl',
  'daoxe',
  'deepgram',
  'deepseek',
  'deepseek-tui',
  'deepseek-web',
  'devin-cli',
  'droid',
  'elevenlabs',
  'fal-ai',
  'featherless',
  'fireworks',
  'fish-audio',
  'forge',
  'free-pi',
  'freebuff',
  'gemini',
  'gemini-cli',
  'gemini-web',
  'gh',
  'github',
  'github-copilot',
  'gitlab',
  'glm',
  'glm-cn',
  'google-ai-plan',
  'grok-cli',
  'grok-web',
  'groq',
  'hermes',
  'huggingface',
  'hyperbolic',
  'iflow',
  'inworld',
  'jcode',
  'jina-ai',
  'kenari',
  'kilo-gateway',
  'kilocode',
  'kimchi',
  'kimi',
  'kiro',
  'mimo-free',
  'minimax',
  'minimax-cn',
  'minimax-code',
  'minimax-code-global',
  'mistral',
  'mmc',
  'mmf',
  'mmg',
  'morph',
  'muse',
  'nan',
  'nanobanana',
  'nebius',
  'nvidia',
  'oai-cc',
  'oai-r',
  'ollama',
  'ollama-local',
  'omp',
  'openadapter',
  'openai',
  'openclaw',
  'opencode',
  'opencode-acp',
  'opencode-go',
  'opencode-zen',
  'opendesign',
  'openrouter',
  'orcarouter',
  'ovh',
  'ovhcloud',
  'perplexity',
  'perplexity-agent',
  'perplexity-web',
  'pi',
  'playht',
  'poolside',
  'qd',
  'qdcn',
  'qdteam',
  'qoder',
  'qoder-cn',
  'qwen',
  'qwencloud',
  'raphael',
  'recraft',
  'roo',
  'runcrate',
  'runwayml',
  'sambanova',
  'sdwebui',
  'selfhosted-embedding',
  'selfhosted-stt',
  'selfhosted-tts',
  'sensenova',
  'sensenova-intl',
  'siliconflow',
  'smelt',
  'stability-ai',
  'sumopod',
  'synthetic',
  'tencent',
  'tinyfish',
  'together',
  'tokenharbor',
  'tokenrouter',
  'tortoise',
  'trae',
  'v1m',
  'venice',
  'vercel-ai-gateway',
  'vertex',
  'vertex-partner',
  'volcengine-ark',
  'voyage-ai',
  'windsurf',
  'workbuddy',
  'xai',
  'xiaomi-mimo',
  'xiaomi-tokenplan',
  'zed',
])

export function getIconPath(id?: string | null, apiType?: string): string {
  if (!id) return '/providers/oai-cc.svg'
  const clean = id.trim().toLowerCase()
  if (clean.startsWith('openai-compatible')) {
    return apiType === 'responses' ? '/providers/oai-r.svg' : '/providers/oai-cc.svg'
  }
  // Anthropic-compatible nodes wear the distinct `anthropic-m` mark, not the
  // Anthropic API logo; this must precede any `includes('anthropic')` check,
  // which would also swallow `anthropic-m` itself.
  if (clean.startsWith('anthropic-compatible')) {
    return '/providers/anthropic-m.svg'
  }
  const alias = ICON_ALIASES[clean]
  if (alias) return `/providers/${alias}.svg`
  // An exact shipped stem resolves even when it is not a runtime catalog row
  // (`kilo-gateway`, `opencode-zen`, model publishers like `deepseek`):
  // gating on the catalog sent those tiles to the generic OpenAI glyph.
  if (SHIPPED_SVG_ICONS.has(clean)) return `/providers/${clean}.svg`
  const catalogId = PROVIDER_CATALOG_MAP.has(clean)
    ? clean
    : PROVIDER_CATALOG.find((p) => p.alias === clean)?.id
  if (catalogId && SHIPPED_SVG_ICONS.has(catalogId)) {
    return `/providers/${catalogId}.svg`
  }
  if (clean.includes('anthropic')) return '/providers/anthropic.svg'
  return apiType === 'responses' ? '/providers/oai-r.svg' : '/providers/oai-cc.svg'
}
