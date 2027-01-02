/**
 * The CLI/IDE tool guide catalog for CliToolsView.
 *
 * Every card's copy is built here from the live origin and the snippet
 * API key; the view owns search, category filtering and rendering.
 */

import { buildOmpGuide } from '../../shared/lib/ompGuide'

// What the guide cards paste. With no key on the instance the snippet still
// has to be shaped like a real config, so it carries an explicit
// placeholder rather than an empty string (an empty apiKey makes pi treat
// the provider as unauthenticated) and the card says why it is a placeholder.
export const API_KEY_PLACEHOLDER = '<your-9router-api-key>'

export const ADAPTER_SUPPORTED_TOOLS = new Set([
  'claude',
  'codex',
  'opencode',
  'droid',
  'crush',
  'kilo',
  'cline',
  'pi',
])

export interface ModelSlot {
  key: string
  label: string
  /** connect flag for this slot, e.g. --haiku */
  flag: string
}

export interface ToolItem {
  id: string
  name: string
  category: 'cli' | 'ide' | 'mitm'
  description: string
  color: string
  image?: string
  icon?: string
  configType: 'env' | 'settings' | 'guide' | 'mitm'
  envVars?: Record<string, string>
  instructions?: string[]
  defaultKey?: string
  url?: string
  /** True only where the client discovers models from /v1/models itself. */
  discovery?: boolean
  /** `9router-rs connect --<flag>` when a real config writer exists. */
  connectFlag?: string
  /** Real tier/role model slots; picker per slot, never one model. */
  modelSlots?: ModelSlot[]
}

/**
 * Exact connect command for a tool with the picked slot models.
 * Null for guide-only tools (Antigravity/Cursor/…): no fake command.
 */
export function connectCommandFor(tool: ToolItem, selected: Record<string, string>): string | null {
  if (!tool.connectFlag) return null
  const parts = [`9router-rs connect --${tool.connectFlag}`]
  for (const slot of tool.modelSlots ?? []) {
    const value = selected[slot.key]?.trim()
    if (value) parts.push(`${slot.flag} ${value}`)
  }
  return parts.join(' ')
}

const slot = (key: string, label: string, flag = `--${key}`): ModelSlot => ({ key, label, flag })

export interface ToolsCatalogInput {
  localOrigin: string
  snippetApiKey: string
  noApiKey: boolean
  autoCompactWindow: 'default' | '100k' | '150k' | '180k'
  enable1mContext: boolean
  /** Picked model per slot key; manual snippets reflect the same picks. */
  selectedModels?: Record<string, string>
}

export function buildToolsCatalog({
  localOrigin,
  snippetApiKey,
  noApiKey,
  autoCompactWindow,
  enable1mContext,
  selectedModels = {},
}: ToolsCatalogInput): ToolItem[] {
  const picked = (key: string, fallback: string) => selectedModels[key]?.trim() || fallback
  return [
    {
      id: 'raphael',
      image: '/providers/raphael.svg',
      name: 'Raphael Agent',
      category: 'cli',
      description: 'Open-source autonomous AI agent for CLI, desktop, editors, and messaging',
      color: '#B8860B',
      configType: 'guide',
      url: 'https://github.com/lw-xiong/raphael-agent',
      instructions: [
        `Run 'raphael model' and choose "Custom endpoint (self-hosted / VLLM / etc.)".`,
        `Enter base URL: ${localOrigin}/v1`,
        noApiKey
          ? 'Create a 9router-rs API key first; Raphael needs it for the custom endpoint.'
          : `Enter API key: ${snippetApiKey}`,
        `Enter any model or combo id exposed by ${localOrigin}/v1/models, then run 'raphael'.`,
        `Manual setup: set model.provider: custom, model.default, model.base_url: ${localOrigin}/v1, and model.key_env: OPENAI_API_KEY in ~/.raphael/config.yaml; store OPENAI_API_KEY in ~/.raphael/.env.`,
      ],
    },
    {
      id: 'claude',
      name: 'Claude Code',
      discovery: false,
      connectFlag: 'claude-code',
      modelSlots: [
        slot('haiku', 'Haiku tier'),
        slot('sonnet', 'Sonnet tier'),
        slot('opus', 'Opus tier'),
        slot('fable', 'Fable tier'),
      ],
      category: 'cli',
      image: '/providers/claude.svg',
      description: 'Anthropic Claude Code CLI research & coding agent',
      color: '#D97757',
      configType: 'env',
      envVars: {
        ANTHROPIC_BASE_URL: `${localOrigin}`,
        ANTHROPIC_API_KEY: 'sk-9router-local-token',
        ...(autoCompactWindow !== 'default'
          ? {
              CLAUDE_CODE_AUTO_COMPACT_WINDOW:
                autoCompactWindow === '100k'
                  ? '100000'
                  : autoCompactWindow === '150k'
                    ? '150000'
                    : '180000',
            }
          : {}),
      },
      instructions: [
        `Add to your shell profile (~/.zshrc or ~/.bashrc):`,
        `export ANTHROPIC_BASE_URL="${localOrigin}"`,
        `export ANTHROPIC_API_KEY="<your-api-key>"`,
        `export ANTHROPIC_DEFAULT_HAIKU_MODEL="${picked('haiku', '<haiku-model-id>')}"`,
        `export ANTHROPIC_DEFAULT_SONNET_MODEL="${picked('sonnet', '<sonnet-model-id>')}"`,
        `export ANTHROPIC_DEFAULT_OPUS_MODEL="${picked('opus', '<opus-model-id>')}"`,
        ...(autoCompactWindow !== 'default'
          ? [
              `export CLAUDE_CODE_AUTO_COMPACT_WINDOW="${
                autoCompactWindow === '100k'
                  ? '100000'
                  : autoCompactWindow === '150k'
                    ? '150000'
                    : '180000'
              }"`,
            ]
          : []),
        enable1mContext
          ? `Run 'claude --model claude-sonnet-4-6[1m]' (or append [1m] to any supported 1M context model).`
          : `Run 'claude' in any directory to start coding with 9router-rs routing.`,
      ],
    },
    {
      id: 'cursor',
      image: '/providers/cursor.svg',
      name: 'Cursor IDE',
      category: 'ide',
      description: 'AI-first code editor with OpenAI/Anthropic model support',
      color: '#3B82F6',
      configType: 'settings',
      instructions: [
        'Open Cursor Settings > Models.',
        `Under OpenAI API Key: enter your 9router-rs API Key.`,
        `Click Override OpenAI Base URL and enter: ${localOrigin}/v1`,
        'Enable your favorite models in the Cursor model list.',
      ],
    },
    {
      id: 'cline',
      image: '/providers/cline.svg',
      name: 'Cline',
      discovery: false,
      connectFlag: 'cline',
      modelSlots: [slot('model', 'Act model'), slot('plan', 'Plan model', '--plan-model')],
      category: 'ide',
      description: 'Autonomous coding agent extension for VS Code',
      color: '#F97316',
      configType: 'settings',
      instructions: [
        'Open Cline extension settings in VS Code.',
        'Select API Provider: "OpenAI Compatible".',
        `Set Base URL: ${localOrigin}/v1`,
        'Set API Key: enter your 9router-rs API Key.',
        `Set Model ID: ${picked('model', 'choose any configured model or combo')}.`,
        `Plan-mode Model ID: ${picked('plan', picked('model', 'same as act model'))}.`,
      ],
    },
    {
      id: 'antigravity',
      name: 'Antigravity',
      category: 'cli',
      image: '/providers/antigravity.svg',
      description:
        'Google Antigravity — provider connection in 9router-rs, no client config writer',
      color: '#4285F4',
      configType: 'guide',
      instructions: [
        'Not supported as a connect target: Antigravity has no custom base-URL config 9router-rs can write, so there is no connect command or template for it.',
        'Use it the other way round: connect your Antigravity account under Providers, then route other tools to its models through this gateway.',
      ],
    },
    {
      id: 'kiro',
      name: 'Kiro MITM',
      category: 'mitm',
      image: '/providers/kiro.svg',
      description: 'Kiro AI IDE transparent request interception',
      color: '#A855F7',
      configType: 'mitm',
      instructions: [
        'Kiro MITM captures telemetry and auth token exchanges.',
        `Ensure Kiro network routing directs through 9router-rs gateway.`,
      ],
    },
    {
      id: 'codex',
      name: 'OpenAI Codex CLI',
      discovery: false,
      connectFlag: 'codex',
      modelSlots: [slot('model', 'Model'), slot('subagent', 'Subagent model', '--subagent-model')],
      category: 'cli',
      image: '/providers/codex.svg',
      description: 'Command line coding assistant and OpenAI client',
      color: '#10B981',
      configType: 'env',
      envVars: {
        OPENAI_BASE_URL: `${localOrigin}/v1`,
        OPENAI_API_KEY: 'sk-9router-local-token',
      },
      instructions: [
        `Manual config (~/.codex/config.toml): model_provider = "9router", model = "${picked('model', '<model-id>')}"${selectedModels.subagent ? `, [agents] default_subagent_model = "${selectedModels.subagent}"` : ''}`,
        `[model_providers.9router] name = "9Router", base_url = "${localOrigin}/v1", wire_api = "responses", http_headers Authorization = "Bearer <your-api-key>"`,
      ],
    },
    {
      id: 'copilot',
      name: 'GitHub Copilot',
      category: 'ide',
      image: '/providers/copilot.svg',
      description: 'GitHub Copilot completions and chat forwarding',
      color: '#6366F1',
      configType: 'guide',
      instructions: [
        'Configurable via VS Code HTTP proxy settings.',
        `Set "http.proxy": "${localOrigin}" in VS Code settings.json.`,
      ],
    },
    {
      id: 'droid',
      image: '/providers/droid.svg',
      name: 'Factory Droid',
      discovery: false,
      connectFlag: 'droid',
      modelSlots: [slot('model', 'Model')],
      category: 'cli',
      description: 'Factory Droid automated software engineering CLI',
      color: '#EC4899',
      configType: 'env',
      envVars: {
        DROID_BASE_URL: `${localOrigin}/v1`,
        DROID_API_KEY: 'sk-9router-local-token',
      },
      instructions: [
        `export DROID_BASE_URL="${localOrigin}/v1"`,
        `export DROID_API_KEY="<your-api-key>"`,
      ],
    },
    {
      id: 'devin',
      image: '/providers/devin-cli.svg',
      name: 'Devin CLI',
      category: 'cli',
      description: 'Devin autonomous software engineer terminal CLI',
      color: '#14B8A6',
      configType: 'env',
      envVars: {
        DEVIN_BASE_URL: `${localOrigin}/v1`,
        DEVIN_API_KEY: 'sk-9router-local-token',
      },
      instructions: [
        `export DEVIN_BASE_URL="${localOrigin}/v1"`,
        `export DEVIN_API_KEY="<your-api-key>"`,
      ],
    },
    {
      id: 'hermes',
      image: '/providers/hermes.svg',
      name: 'Hermes Agent',
      category: 'cli',
      description: 'Hermes multi-step autonomous agent environment',
      color: '#F59E0B',
      configType: 'env',
      envVars: {
        HERMES_BASE_URL: `${localOrigin}/v1`,
        HERMES_API_KEY: 'sk-9router-local-token',
      },
      instructions: [
        `export HERMES_BASE_URL="${localOrigin}/v1"`,
        `export HERMES_API_KEY="<your-api-key>"`,
      ],
    },
    {
      id: 'openclaw',
      image: '/providers/openclaw.svg',
      name: 'Open Claw',
      category: 'cli',
      description: 'Open-source web scraping and agentic tool caller',
      color: '#8B5CF6',
      configType: 'env',
      instructions: [
        `export OPENCLAW_ENDPOINT="${localOrigin}/v1"`,
        `export OPENCLAW_API_KEY="<your-api-key>"`,
      ],
    },
    {
      id: 'kilo',
      name: 'Kilo Code',
      discovery: false,
      connectFlag: 'kilo',
      modelSlots: [slot('model', 'Model')],
      category: 'cli',
      image: '/providers/kilocode.svg',
      description: 'Lightweight terminal coding assistant',
      color: '#06B6D4',
      configType: 'env',
      instructions: [
        `Manual config (~/.local/share/kilo/auth.json): {"auth":{"openai-compatible":{"type":"api-key","apiKey":"<your-api-key>","baseUrl":"${localOrigin}/v1","model":"${picked('model', '<model-id>')}"}}}`,
      ],
    },
    {
      id: 'grok-build',
      image: '/providers/grok-cli.svg',
      name: 'Grok Build',
      category: 'cli',
      description: 'xAI Grok build and reasoning terminal suite',
      color: '#E11D48',
      configType: 'env',
      instructions: [
        `export GROK_BASE_URL="${localOrigin}/v1"`,
        `export GROK_API_KEY="<your-api-key>"`,
      ],
    },
    {
      id: 'opencode',
      name: 'OpenCode',
      discovery: false,
      connectFlag: 'opencode',
      modelSlots: [
        slot('model', 'Model'),
        slot('small', 'Small model', '--small-model'),
        slot('explorer', 'Explorer agent model', '--explorer-model'),
      ],
      category: 'cli',
      image: '/providers/opencode.svg',
      description: 'Open source AI code engine with native completions',
      color: '#22C55E',
      configType: 'env',
      instructions: [
        `Manual config (~/.config/opencode/opencode.json): {"provider":{"9router":{"npm":"@ai-sdk/openai-compatible","options":{"baseURL":"${localOrigin}/v1","apiKey":"<your-api-key>"},"models":{${[
          picked('model', '<model-id>'),
          selectedModels.small,
          selectedModels.explorer,
        ]
          .filter(Boolean)
          .map((id) => `"${id}":{"name":"${id}"}`)
          .join(
            ','
          )}}}},"model":"9router/${picked('model', '<model-id>')}"${selectedModels.small ? `,"small_model":"9router/${selectedModels.small}"` : ''}${selectedModels.explorer ? `,"agent":{"explorer":{"model":"9router/${selectedModels.explorer}"}}` : ''}}`,
      ],
    },
    {
      id: 'cowork',
      name: 'Claude Cowork',
      category: 'ide',
      image: '/providers/claude.svg',
      description: 'Claude Desktop MCP server and multi-agent coordination',
      color: '#D97757',
      configType: 'settings',
      instructions: [
        'Add 9router-rs MCP servers to your claude_desktop_config.json.',
        `Point MCP endpoints to ${localOrigin}/v1.`,
      ],
    },
    {
      id: 'roo',
      image: '/providers/roo.svg',
      name: 'Roo Code',
      category: 'ide',
      description: 'Roo Code VS Code AI assistant',
      color: '#38BDF8',
      configType: 'settings',
      instructions: [
        'In Roo Code provider settings, select OpenAI Compatible.',
        `Base URL: ${localOrigin}/v1`,
        'API Key: enter your 9router-rs key.',
      ],
    },
    {
      id: 'continue',
      image: '/providers/continue.svg',
      name: 'Continue.dev',
      category: 'ide',
      description: 'Open-source autopilot extension for VS Code & JetBrains',
      color: '#F43F5E',
      configType: 'settings',
      instructions: [
        'In ~/.continue/config.json, configure models with:',
        `"apiBase": "${localOrigin}/v1"`,
        '"apiKey": "<your-api-key>"',
      ],
    },
    {
      id: 'amp',
      image: '/providers/amp.svg',
      name: 'Amp CLI',
      category: 'cli',
      color: '#F97316',
      description: 'Sourcegraph Amp coding assistant CLI with 9router-rs model aliases',
      configType: 'guide',
      instructions: [
        `export OPENAI_BASE_URL="${localOrigin}/v1"`,
        `export OPENAI_API_KEY="<your-api-key>"`,
        `amp --model "gemini-2.5-pro"`,
      ],
    },
    {
      id: 'qwen',
      image: '/providers/qwen.svg',
      name: 'Qwen Code',
      category: 'cli',
      color: '#10B981',
      description: 'Alibaba Qwen Code CLI — supports OpenAI, Anthropic & Gemini providers',
      configType: 'guide',
      instructions: [
        `Configure ~/.qwen/settings.json:`,
        `Set "selectedType": "openai", "baseUrl": "${localOrigin}/v1", "apiKey": "<your-api-key>"`,
      ],
    },
    {
      id: 'deepseek-tui',
      image: '/providers/deepseek-tui.svg',
      name: 'DeepSeek TUI',
      category: 'cli',
      color: '#4D6BFE',
      description: 'DeepSeek Terminal Coding Agent (Rust TUI)',
      configType: 'env',
      instructions: [
        `Configure ~/.deepseek/config.toml:`,
        `Set provider to "openai" mode with base_url = "${localOrigin}/v1"`,
      ],
    },
    {
      id: 'jcode',
      image: '/providers/jcode.svg',
      name: 'jcode',
      category: 'cli',
      color: '#FF6B35',
      description: 'High-performance Rust-based coding agent harness',
      configType: 'env',
      instructions: [
        `export JCODE_9ROUTER_API_KEY="<your-api-key>"`,
        `Configure [[providers.9router]] with base_url = "${localOrigin}/v1"`,
      ],
    },
    {
      id: 'opendesign',
      image: '/providers/opendesign.svg',
      name: 'OpenDesign',
      category: 'cli',
      color: '#7C3AED',
      description: 'OpenDesign — claude.ai/design open-sourced! Agent-native design skills pack',
      configType: 'guide',
      instructions: [
        `/plugin marketplace add manalkaff/opendesign`,
        `/plugin install opendesign@opendesign`,
        `Inherits host agent's model config via 9router-rs.`,
      ],
    },
    {
      id: 'pi',
      name: 'Pi',
      image: '/providers/pi.svg',
      discovery: false,
      connectFlag: 'pi',
      modelSlots: [slot('model', 'Model (repeat --model for a list)')],
      category: 'cli',
      color: '#111827',
      description: 'pi coding agent — point ~/.pi/agent/models.json at the 9router-rs gateway',
      configType: 'settings',
      instructions: [
        `Add a 9router-rs provider to ~/.pi/agent/models.json (Windows: %USERPROFILE%\\.pi\\agent\\models.json):`,
        `{"providers":{"9router":{"baseUrl":"${localOrigin}/v1","api":"openai-completions","apiKey":"${snippetApiKey}","models":[{"id":"${picked('model', 'kr/claude-sonnet-4.5')}","name":"9router ${picked('model', 'kr/claude-sonnet-4.5')}","reasoning":true,"contextWindow":200000,"maxTokens":64000}]}}}`,
        noApiKey
          ? `No API key exists yet — open API Keys, create one, then reopen this card. Pasting the line as-is will send "<your-9router-api-key>" upstream and get 401.`
          : `Run 'pi', then /model to pick the model — models.json is re-read without a restart.`,
        `If the model does not show up, set "api" to "openai-responses"; the gateway serves both lanes.`,
        `List every routable id with: curl -s ${localOrigin}/v1/models -H "Authorization: Bearer ${snippetApiKey}"`,
      ],
    },
    {
      id: 'omp',
      name: 'Oh My Pi',
      image: '/providers/omp.svg',
      discovery: true,
      connectFlag: 'omp',
      modelSlots: [
        slot('default', 'Default role', '--default-model'),
        slot('smol', 'Smol role', '--smol-model'),
        slot('slow', 'Slow role', '--slow-model'),
      ],
      category: 'cli',
      color: '#7C3AED',
      description: 'omp coding agent — register the gateway in ~/.omp/agent/models.yml',
      configType: 'guide',
      instructions: [...buildOmpGuide({ origin: localOrigin, hasApiKey: !noApiKey }).instructions],
    },
    {
      id: 'crush',
      image: '/providers/crush.svg',
      name: 'Crush',
      discovery: false,
      connectFlag: 'crush',
      modelSlots: [slot('model', 'Model (repeat --model for a list)')],
      category: 'cli',
      color: '#8B5CF6',
      description: 'Crush AI terminal agent — configure ~/.config/crush/crush.json',
      configType: 'guide',
      instructions: [
        `Add 9router-rs to your Crush config in ~/.config/crush/crush.json:`,
        `{"providers":{"9router":{"type":"openai-compat","base_url":"${localOrigin}/v1","api_key":"${snippetApiKey}","models":[{"id":"${picked('model', 'kr/claude-sonnet-4.5')}","name":"${picked('model', 'kr/claude-sonnet-4.5')}","context_window":128000}]}}}`,
        noApiKey
          ? `No API key exists yet — create one in API Keys first, then update "api_key".`
          : `Point your active model to 9router in crush.json or pass --provider 9router on startup.`,
        `List available models: curl -s ${localOrigin}/v1/models -H "Authorization: Bearer ${snippetApiKey}"`,
      ],
    },
    {
      id: 'forge',
      image: '/providers/forge.svg',
      name: 'Forge',
      category: 'cli',
      color: '#F97316',
      description: 'Forge AI coding CLI — configure ~/.forge/config.toml',
      configType: 'guide',
      instructions: [
        `Configure 9router-rs endpoint under the [openai] section in ~/.forge/config.toml:`,
        `[openai]\nbase_url = "${localOrigin}/v1"\napi_key = "${snippetApiKey}"`,
        noApiKey
          ? `No API key exists yet — create one in API Keys first, then update api_key.`
          : `Run 'forge' to start working with models routed through 9router-rs.`,
        `Optionally override model via --model flag or config.toml default_model setting.`,
      ],
    },
    {
      id: 'smelt',
      image: '/providers/smelt.svg',
      name: 'Smelt',
      category: 'cli',
      color: '#E11D48',
      description: 'Smelt terminal coding agent — configure ~/.smelt/config.json',
      configType: 'guide',
      instructions: [
        `Add 9router-rs gateway configuration to ~/.smelt/config.json:`,
        `{"baseUrl":"${localOrigin}/v1","apiKey":"${snippetApiKey}","_managedBy":"9router"}`,
        noApiKey
          ? `No API key exists yet — create one in API Keys first, then update "apiKey".`
          : `Launch 'smelt' in your workspace directory to begin.`,
        `Compatible with standard OpenAI completions and Responses endpoints.`,
      ],
    },
    {
      id: 'codewhale',
      image: '/providers/codewhale.svg',
      name: 'CodeWhale',
      category: 'cli',
      color: '#06B6D4',
      description: 'CodeWhale terminal developer suite — configure ~/.codewhale/config.toml',
      configType: 'guide',
      instructions: [
        `Add 9router-rs endpoint under [openai] in ~/.codewhale/config.toml:`,
        `[openai]\nbase_url = "${localOrigin}/v1"\napi_key = "${snippetApiKey}"`,
        noApiKey
          ? `No API key exists yet — create one in API Keys first, then update api_key.`
          : `Run 'codewhale' to begin terminal-assisted coding workflows.`,
        `Verify connection with: codewhale check`,
      ],
    },
  ]
}
