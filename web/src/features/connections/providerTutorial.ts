// Beginner setup tutorials, shown in-dashboard on the connections overview
// and on every provider detail page. Pure data + a resolver so the content
// is unit-testable without mounting a component; ProviderTutorialPanel.svelte
// is the only renderer.
//
// Honesty rules for this copy: a step may only name a button or flow that
// exists in this dashboard (Add API Key / OAuth / Sync Models / connection
// test / Playground), key links come from the provider catalog notice the
// caller passes in (never a hardcoded URL that can rot), and the
// subscription/OAuth lanes (Kiro, AntigravityCLI) say plainly that they are
// default-off behind a terms-of-service acknowledgement.

export interface TutorialStep {
  title: string
  body: string
}

export interface ProviderTutorial {
  /** Stable id: the provider id, or 'getting-started' / 'custom' / a category. */
  id: string
  title: string
  /** Short category label, e.g. "Free · no key needed". */
  badge: string
  summary: string
  steps: TutorialStep[]
  warnings: string[]
  /** Catalog-provided "where to get a key / sign up" link, when one exists. */
  keyUrl?: string
  keyUrlLabel?: string
}

export interface TutorialInput {
  providerId: string
  providerName?: string
  /** Catalog category: free | freeTier | apikey | oauth | webCookie | custom. */
  category?: string
  noAuth?: boolean
  /** True when this page is a user-created compatible endpoint node. */
  isCustomNode?: boolean
  authModes?: string[]
  /** From the catalog notice/website fields, in the caller's priority order. */
  apiKeyUrl?: string
  signupUrl?: string
  website?: string
}

const SYNC_AND_TEST: TutorialStep[] = [
  {
    title: 'Sync the model list',
    body: 'Scroll to the Models section on this page and press “Sync Models”. That asks the provider which models your account can actually use, instead of trusting a built-in list. If sync fails, the last good list is kept and the error is shown — fix the connection first, then sync again.',
  },
  {
    title: 'Test before you rely on it',
    body: 'Use the test action on the connection (or the per-model test in the Models section) and wait for a green result. Then send one short message in the Playground with one of the synced models. A model that answers there will answer your apps too.',
  },
  {
    title: 'Use the model id as shown',
    body: 'Copy the full model id from the Models section (it includes this provider’s prefix, like “oc/…” or “kr/…”). Paste that exact id into your app or combo — the bare model name without the prefix may route somewhere else.',
  },
]

const KEY_SAFETY =
  'Treat an API key like a password: paste it only into this dashboard, never into a chat, screenshot, or shared config. If a key leaks, delete it at the provider and create a new one.'

function keyLink(input: TutorialInput): Pick<ProviderTutorial, 'keyUrl' | 'keyUrlLabel'> {
  if (input.apiKeyUrl) return { keyUrl: input.apiKeyUrl, keyUrlLabel: 'Get an API key' }
  if (input.signupUrl) return { keyUrl: input.signupUrl, keyUrlLabel: 'Sign up / learn more' }
  if (input.website) return { keyUrl: input.website, keyUrlLabel: 'Provider website' }
  return {}
}

function freeNoAuth(name: string, id: string): ProviderTutorial {
  return {
    id,
    title: `Set up ${name}`,
    badge: 'Free · no key needed',
    summary: `${name} works with no account and no API key. There is nothing to paste — the models are already available, subject to the free lane’s rate limits.`,
    steps: [
      {
        title: 'Nothing to connect',
        body: `This provider is marked “no auth”: 9router-rs calls the free lane directly. If you see no “Add connection” button here, that is expected, not a bug.`,
      },
      ...SYNC_AND_TEST,
    ],
    warnings: [
      'Free lanes are shared and rate-limited. A “429 Too Many Requests” answer means the free quota for the current window is used up — wait for the reset shown in the dashboard, or add a paid/API-key provider as a fallback in a combo.',
      'Free model rosters change without notice. If a model disappears, sync again and pick a current one.',
    ],
  }
}

function apiKeyTutorial(
  input: TutorialInput,
  name: string,
  extra: Partial<ProviderTutorial> = {}
): ProviderTutorial {
  return {
    id: input.providerId,
    title: `Set up ${name}`,
    badge: 'API Key',
    summary: `${name} is connected with an API key from your own ${name} account. You create the key on the provider’s site, paste it here once, then sync and test.`,
    steps: [
      {
        title: `Create an account and an API key at ${name}`,
        body: input.apiKeyUrl
          ? 'Use the “Get an API key” link below this tutorial. Sign in (or sign up), open the API-keys page, create a key, and copy it immediately — most providers show the full key only once.'
          : `Sign in on the ${name} website, open its API-keys page, create a key, and copy it immediately — most providers show the full key only once.`,
      },
      {
        title: 'Add the key here',
        body: 'On this page press the API Key / Add connection button, give the connection a name you will recognise (for example “main”), paste the key, and save. The dashboard validates the key when you test it; a typo here is the most common beginner failure.',
      },
      ...SYNC_AND_TEST,
    ],
    warnings: [KEY_SAFETY],
    ...keyLink(input),
    ...extra,
  }
}

function oauthTutorial(
  input: TutorialInput,
  name: string,
  extra: Partial<ProviderTutorial> = {}
): ProviderTutorial {
  return {
    id: input.providerId,
    title: `Set up ${name}`,
    badge: 'OAuth · sign in with your account',
    summary: `${name} is connected by signing in with your existing account — there is no API key to create or paste. The dashboard opens the provider’s login page and stores the resulting session.`,
    steps: [
      {
        title: 'Start the sign-in here',
        body: 'Press the OAuth / Connect button on this page. A browser window (or a code to enter on the provider’s site) opens — sign in with the account that holds your plan and approve the access request.',
      },
      {
        title: 'Finish the callback',
        body: 'After approving, you are sent back to this dashboard automatically. On some setups (phone, remote server) the browser cannot reach the dashboard, so the dialog asks you to paste the callback URL or code instead — copy the whole address from the browser bar and paste it exactly as shown.',
      },
      {
        title: 'Check the connection row',
        body: 'Your account should now appear in the Connections list on this page, switched on. If it shows an error, read the message before retrying: an expired or revoked session is fixed by reconnecting, not by adding a second copy.',
      },
      ...SYNC_AND_TEST,
    ],
    warnings: [
      'OAuth here reuses a consumer/subscription session through a proxy. That is not always what the provider’s terms allow, and the provider can restrict or ban the account. Only connect an account you can afford to lose, and read any risk notice the dashboard shows before continuing.',
    ],
    ...keyLink(input),
    ...extra,
  }
}

const SPECIFIC: Record<string, (input: TutorialInput, name: string) => ProviderTutorial> = {
  opencode: (input, name) => freeNoAuth(name, input.providerId),
  zen: (input, name) => freeNoAuth(name, input.providerId),
  kilocode: (input, name) =>
    input.noAuth || input.category === 'free' || input.category === 'freeTier'
      ? {
          ...freeNoAuth(name, input.providerId),
          badge: 'Free tier',
          summary: `${name}’s free models need no key to start. If you later add a ${name} account key, the same page accepts it and unlocks the paid roster.`,
        }
      : apiKeyTutorial(input, name),
  kilo: (input, name) => SPECIFIC.kilocode(input, name),
  'opencode-zen': (input, name) =>
    apiKeyTutorial(input, name, {
      summary: `${name} is the paid/key lane next to the free OpenCode models. Sign in to the OpenCode console (or paste a console API key) to use its full roster; the free “oc/…” models keep working without it.`,
    }),
  gemini: (input, name) =>
    apiKeyTutorial(input, name, {
      summary: `${name} here means Google’s Gemini API with your own API key (created in Google AI Studio) — not a Gemini web login and not AntigravityCLI. The free tier of that key has its own per-model rate limits.`,
      warnings: [
        KEY_SAFETY,
        'A 429 from Gemini usually means the key’s free-tier quota for that model is exhausted, not that the key is broken. Check the quota tracker, wait for the reset, or pick another model.',
      ],
    }),
  tokenharbor: (input, name) =>
    apiKeyTutorial(input, name, {
      summary: `${name} is an aggregator: one API key from your ${name} account unlocks its whole model roster here. Create the key on their site, paste it on this page, then sync — the synced list is the roster your key can really call.`,
    }),
  cf: (input, name) =>
    apiKeyTutorial(input, name, {
      badge: 'API Key · free daily allocation',
      summary: `${name} runs on your own Cloudflare account: you need both an API token with Workers AI permissions and your Account ID. The free allocation is 10,000 Neurons per day, resetting at 00:00 UTC; beyond it, usage bills per Neuron.`,
      steps: [
        {
          title: 'Create a Workers AI API token',
          body: 'In the Cloudflare dashboard open My Profile → API Tokens, create a token with the Workers AI permissions (Read + Edit), and copy it. Your Account ID is shown in the dashboard sidebar / Workers & Pages overview — copy that too; the token alone is not enough.',
        },
        {
          title: 'Add token + Account ID here',
          body: 'Press the API Key / Add connection button on this page, paste the token, fill in the Account ID field, and save. Each connection carries its own Account ID, so several Cloudflare accounts can sit side by side.',
        },
        ...SYNC_AND_TEST,
      ],
      warnings: [
        KEY_SAFETY,
        'Model ids look like “cf/@cf/meta/llama-3.3-70b-instruct-fp8-fast” — copy the whole id including the @cf part. Only a curated set of text models is listed, intersected with what Cloudflare currently serves.',
        'A 429 or quota error usually means the day’s 10,000 free Neurons are spent. It resets at 00:00 UTC; bigger models spend Neurons faster.',
      ],
    }),
  glm: (input, name) =>
    apiKeyTutorial(input, name, {
      badge: 'API Key · Coding Plan',
      summary: `${name} is Z.ai’s subscription for GLM models in coding tools. You paste your Coding Plan key here — not a pay-as-you-go Z.ai API key, which does not work on the plan’s coding endpoint.`,
      warnings: [
        KEY_SAFETY,
        'Z.ai limits the Coding Plan to officially supported tools and products. Routing it through this gateway is outside that list and may violate the plan terms, risking rate limits or account action — connect only if you accept that.',
        'Only three models are callable on the plan: glm/glm-5.4, glm/glm-5.3 and glm/glm-5.3-flash. They appear even before the first sync; syncing never adds others.',
      ],
    }),
  ollama: (input, name) =>
    apiKeyTutorial(input, name, {
      summary: `${name} is Ollama’s hosted cloud: create an API key in your Ollama account settings, paste it here, then sync. No local Ollama install is needed, and usage counts against your Ollama plan.`,
      warnings: [
        KEY_SAFETY,
        'Model ids keep their colon tags, like “ollama/qwen3:32b” — copy the id exactly as shown, colon included. The “:cloud” suffix you may know from a local Ollama server is not used here.',
      ],
    }),
  'ollama-local': (input, name) => ({
    id: input.providerId,
    title: `Set up ${name}`,
    badge: 'Free · local · no key needed',
    summary: `${name} runs models with the Ollama server on this same machine, locked to http://127.0.0.1:11434/v1. There is no API key and no account — but because it dials a loopback address, connecting needs dashboard login on and an explicit private-networking opt-in.`,
    steps: [
      {
        title: 'Install Ollama and pull a model',
        body: 'Install Ollama on the machine running 9router-rs, start it, and pull at least one model (for example “ollama pull qwen3:32b”). It must listen on the default port 11434 — LAN/remote hosts and custom ports are not supported for this provider.',
      },
      {
        title: 'Turn dashboard login on',
        body: 'Loopback providers are only allowed when the dashboard requires a login, so nobody on the network can make the gateway dial local services. If login is off, enable it in Settings first; the connect step will refuse until then.',
      },
      {
        title: 'Connect and tick the opt-in',
        body: 'Press Connect on this page. The base URL is shown fixed — there is nothing to type. Tick “Allow private networking for this connection”, press Check to probe the local server, then save. The connection is active immediately, with no key stored.',
      },
      ...SYNC_AND_TEST,
    ],
    warnings: [
      'Model ids keep their colon tags under this prefix, like “ollama-local/qwen3:32b” — copy the id exactly as shown. This is separate from Ollama Cloud (“ollama/…”), which needs an Ollama account key.',
      'If Check fails, Ollama is usually not running on this machine or has no models pulled. Start it locally and sync again; pointing this provider at another machine is deliberately not possible.',
    ],
    ...keyLink(input),
  }),
  kiro: (input, name) => ({
    id: input.providerId,
    title: `Set up ${name}`,
    badge: 'OAuth / account · default off',
    summary: `${name} (AWS) is connected with your own AWS/Kiro account, not a plain API key. It is default-off: nothing connects until you read the risk notice and tick the acknowledgement in the connect dialog.`,
    steps: [
      {
        title: 'Read the risk notice first',
        body: 'Press Connect on this page. Before any method is offered, the dialog shows the Kiro risk notice and an “I understand and accept the risk” checkbox. That gate is deliberate — do not tick it until you have read the warning below.',
      },
      {
        title: 'Pick a sign-in method',
        body: 'AWS Builder ID (recommended for beginners) shows a short device code: open the AWS page it names, enter the code, and approve. IAM Identity Center is for work accounts with an organisation start URL. Google/GitHub sign-in asks you to paste the callback back manually. API Key and Import Token are advanced options for headless/IDE credentials.',
      },
      {
        title: 'Wait for the connection row',
        body: 'When the flow finishes, your account appears in the Connections list on this page. Device-code flows can take a few seconds after you approve — do not start a second one while the first is polling.',
      },
      ...SYNC_AND_TEST,
    ],
    warnings: [
      'Default off, on purpose: Kiro is a proprietary AWS product, and routing it through a third-party proxy may violate Kiro/AWS terms and risk account action. Connect only an account you can afford to lose.',
      'The Kiro free tier is small (50 credits/month at the time of writing). Heavy agent use drains it fast; watch the quota tracker instead of discovering the limit mid-task.',
    ],
    ...keyLink(input),
  }),
  'antigravity-cli': (input, name) => ({
    id: input.providerId,
    title: `Set up ${name}`,
    badge: 'OAuth · Google account · default off',
    summary: `${name} is connected by signing in with the Google account that holds your AntigravityCLI access. It is default-off behind a risk acknowledgement — there is no API key to paste.`,
    steps: [
      {
        title: 'Read the risk notice first',
        body: 'Press the OAuth / Connect button on this page and read the risk notice. Continuing means you accept that this reuses a consumer Google session through a proxy.',
      },
      {
        title: 'Pick the right sign-in method',
        body: 'Three different things are easy to confuse. (1) Google account sign-in — this page: your AntigravityCLI access, models as agy/…, quota split into Gemini and Claude/GPT buckets. (2) Enterprise / own Google Cloud project — still this page, but enter your organisation project id in the dialog’s manual project field instead of using the shared consumer project; there is no separate Enterprise login here. (3) API key — not AntigravityCLI at all: use the separate Google Gemini provider with a key from Google AI Studio. Do not paste an API key into this dialog.',
      },
      {
        title: 'Sign in with Google',
        body: 'The dialog opens Google’s sign-in page. Use the account that has AntigravityCLI access and approve. You are then sent back to this dashboard; if the browser cannot reach it (phone or remote server), paste the full callback URL into the dialog exactly as shown. Add more Google accounts the same way — each becomes its own connection row, and a 401/429 on one account fails over to the next signed-in account.',
      },
      {
        title: 'Check the connection row',
        body: 'Your Google account should appear in the Connections list, switched on. If models answer with a quota or project error, reconnect once before changing anything else — the session, not the model list, is usually the stale part.',
      },
      ...SYNC_AND_TEST,
    ],
    warnings: [
      'Default off, on purpose: this is a subscription/OAuth session not officially licensed for proxy/router use. Google can restrict or ban the account. Only connect an account you can afford to lose.',
      'Gemini model caps (context window, max output, thinking effort) differ per model variant — check the caps shown next to each synced model and in the request log instead of assuming one size fits all.',
    ],
    ...keyLink(input),
  }),
}

function customTutorial(input: TutorialInput, name: string): ProviderTutorial {
  return {
    id: 'custom',
    title: `Set up ${name}`,
    badge: 'Custom provider · your endpoint',
    summary:
      'A custom provider is any OpenAI- or Anthropic-compatible endpoint you point 9router-rs at: a local server, a company gateway, or another aggregator. You supply the base URL and (usually) its API key.',
    steps: [
      {
        title: 'Get the endpoint details',
        body: 'From the service you are connecting you need three things: the base URL (for example “https://example.com/v1”), the API key it issued you (some local servers need none), and the model names it serves. If the service gave you an OpenAI-style example, the base URL is the part before “/chat/completions”.',
      },
      {
        title: 'Create the provider, then add a key',
        body: 'Use “Add Custom Provider” on the connections overview, pick OpenAI- or Anthropic-compatible to match the endpoint, and choose a short prefix — model ids are published as “prefix/model”, so pick something you will recognise. Then add a connection on this page with the endpoint’s API key.',
      },
      {
        title: 'Fetch or add the models',
        body: 'Use the fetch/sync action in the Models section to pull the endpoint’s own model list into a preview and add the ones you want. If the endpoint has no model list, add models manually with their exact ids, context window, and max output so caps and combos behave.',
      },
      {
        title: 'Test before you rely on it',
        body: 'Run the connection test, then send one short Playground message. The usual beginner failures are a base URL with a trailing path the endpoint does not expect, the wrong compatible type, and a model id the endpoint does not serve — the error text in the request log names which one it was.',
      },
    ],
    warnings: [KEY_SAFETY],
    ...keyLink(input),
  }
}

/** Overview-level orientation: which category to pick, in Harry's order. */
export function gettingStartedTutorial(): ProviderTutorial {
  return {
    id: 'getting-started',
    title: 'New here? Start with one provider',
    badge: 'Beginner guide',
    summary:
      'Providers are grouped by how you connect them. Pick one group, open a provider, and follow the step-by-step guide on its page — you do not need to set up everything at once.',
    steps: [
      {
        title: 'Free — nothing to paste',
        body: 'Free providers (such as the OpenCode/Zen and Kilo free lanes) work with no account and no key. Open one, sync its models, and test in the Playground. Expect shared rate limits: a 429 means “wait for the reset”, not “you broke it”.',
      },
      {
        title: 'API Key — bring a key from the provider',
        body: 'For Gemini, TokenHarbor, Cloudflare Workers AI, GLM Coding Plan, Ollama Cloud, and most others you create an account on the provider’s site, generate an API key there, and paste it into that provider’s page here. Each provider page links to where its key is created.',
      },
      {
        title: 'OAuth — sign in with an account you already have',
        body: 'Kiro and AntigravityCLI connect by signing in (AWS or Google) instead of pasting a key. Both are default-off behind a terms-of-service risk acknowledgement, because proxying a consumer session can get the account restricted. Read that notice before connecting.',
      },
      {
        title: 'Custom — your own endpoint',
        body: '“Add Custom Provider” registers any OpenAI- or Anthropic-compatible base URL (local server, company gateway, another aggregator) with its key and model list.',
      },
      {
        title: 'Then: sync, test, copy the model id',
        body: 'Whichever group you chose: press “Sync Models” on the provider page, run the connection/model test, send one Playground message, and copy the full prefixed model id (like “oc/…”) into your app. The request log under Analytics shows exactly what each call did.',
      },
    ],
    warnings: [KEY_SAFETY],
  }
}

/**
 * Resolve the tutorial for a provider page. Specific copy wins for the
 * providers beginners actually ask about; everything else falls back to an
 * honest per-category guide, so no provider page is ever tutorial-less.
 */
export function resolveProviderTutorial(input: TutorialInput): ProviderTutorial {
  const name = input.providerName?.trim() || input.providerId
  // Specific copy wins even when a built-in provider has
  // materialized its internal node (cf/glm/ollama/gemini):
  // the generic custom guide hid their setup steps (Harry
  // 2026-12-31, no setup guide on those pages).
  const specificId = input.providerId.toLowerCase() === 'antigravity' ? 'antigravity-cli' : input.providerId.toLowerCase()
  const specific = SPECIFIC[specificId]
  if (specific) return specific(input, name)
  if (input.isCustomNode || input.category === 'custom') return customTutorial(input, name)
  if (input.noAuth) return freeNoAuth(name, input.providerId)
  switch (input.category) {
    case 'free':
    case 'freeTier':
      return {
        ...apiKeyTutorial(input, name),
        badge: 'Free tier',
        summary: `${name} has a free tier, but it still needs your own account: create a free account, generate its API key, and paste it here. “Free” describes the pricing, not the setup.`,
        warnings: [
          KEY_SAFETY,
          'Free-tier quotas are per account and per model. A 429 usually means that quota is used up for now — check the quota tracker and wait for the reset.',
        ],
      }
    case 'oauth':
      return oauthTutorial(input, name)
    case 'webCookie':
      return {
        ...oauthTutorial(input, name),
        badge: 'Web login',
        summary: `${name} is connected through its website login rather than an API key. Follow the sign-in the dialog opens; if it asks for a cookie or token from the site, paste exactly what the dialog describes and nothing else.`,
      }
    default:
      return apiKeyTutorial(input, name)
  }
}
