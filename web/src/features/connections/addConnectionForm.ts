export interface AzureConnectionData {
  azureEndpoint: string
  apiVersion: string
  deployment: string
  deploymentMode: string
  deploymentNames: string
  organization: string
}

export interface AwsConnectionData {
  accessKeyId: string
  sessionToken: string
  profile: string
  region: string
}

/**
 * Ollama Local is locked to this exact loopback base
 * server-side; the form only displays it and collects
 * the private-networking opt-in. No host URL is ever
 * sent (no LAN/remote/custom port in v1).
 */
export const OLLAMA_LOCAL_BASE = 'http://127.0.0.1:11434/v1'

/** OVHcloud AI: locked public base, optional API key (blank = anonymous). */
export const OVH_BASE_URL = 'https://oai.endpoints.kepler.ai.cloud.ovh.net/v1'

export interface AddConnectionFormInput {
  providerId: string
  isMistral: boolean
  formMistralUsageType: 'vibe' | 'api'
  isOllamaLocal: boolean
  /** Explicit private-networking opt-in ticked. */
  ollamaLocalOptIn: boolean
  isAzure: boolean
  azureData: AzureConnectionData
  usesAwsCredentialForm: boolean
  awsData: AwsConnectionData
  isCloudflareAi: boolean
  cloudflareAccountId: string
  hasProviderRegions: boolean
  region: string
  formDeepSeekCookie: string
  isOpenDesign: boolean
  formOpenDesignControlKey: string
  isCompatible: boolean
  formDefaultModel: string
}

export function credentialLabelFor(input: {
  isMistral: boolean
  formMistralUsageType: 'vibe' | 'api'
  isDeepSeekWeb: boolean
  isCookie: boolean
  providerId: string
}): string {
  const { isMistral, formMistralUsageType, isDeepSeekWeb, isCookie, providerId } = input
  return providerId === 'ollama-local'
    ? 'Local connection'
    : providerId === 'ovh'
      ? 'API Key (optional)'
      : isMistral && formMistralUsageType === 'vibe'
        ? 'Vibe API Key'
        : isDeepSeekWeb
          ? 'User Token'
          : isCookie
            ? 'Cookie Value'
            : providerId === 'qoder'
              ? 'Personal Access Token (PAT)'
              : 'API Key'
}

export function credentialPlaceholderFor(input: {
  isMistral: boolean
  formMistralUsageType: 'vibe' | 'api'
  isDeepSeekWeb: boolean
  isCookie: boolean
  providerId: string
  isXaiApiKey: boolean
  usesAwsCredentialForm: boolean
}): string {
  const {
    isMistral,
    formMistralUsageType,
    isDeepSeekWeb,
    isCookie,
    providerId,
    isXaiApiKey,
    usesAwsCredentialForm,
  } = input
  return isMistral && formMistralUsageType === 'vibe'
    ? 'API Key from chat.mistral.ai/code/extensions'
    : isDeepSeekWeb
      ? 'the userToken from chat.deepseek.com localStorage'
      : isCookie
        ? providerId === 'grok-web'
          ? 'sso=xxxxx... or just the raw value'
          : providerId === 'gemini-web'
            ? '__Secure-1PSID=...; __Secure-1PSIDTS=...'
            : 'eyJhbGciOi...'
        : isXaiApiKey
          ? 'xai-...'
          : providerId === 'qoder'
            ? 'pt-...'
            : usesAwsCredentialForm
              ? 'AWS secret access key'
              : ''
}

export function bulkPlaceholderFor(
  isCloudflareAi: boolean,
  providerId: string,
  fallback: string
): string {
  return isCloudflareAi
    ? 'name1|sk-key1|acc123456\nname2|sk-key2|def789012\nsk-key-only-auto-named'
    : providerId === 'qoder'
      ? 'name1|pt-xxxxx\nname2|pt-yyyyy\npt-only-auto-named'
      : fallback
}

export function buildProviderSpecificData(
  input: AddConnectionFormInput
): Record<string, unknown> | undefined {
  const {
    providerId,
    isMistral,
    formMistralUsageType,
    isOllamaLocal,
    isAzure,
    azureData,
    usesAwsCredentialForm,
    awsData,
    isCloudflareAi,
    cloudflareAccountId,
    hasProviderRegions,
    region,
    formDeepSeekCookie,
    isOpenDesign,
    formOpenDesignControlKey,
  } = input
  if (isMistral) {
    return { usageLane: formMistralUsageType }
  }
  if (isOllamaLocal) {
    // Locked loopback base is server-owned: send no
    // baseUrl at all. The opt-in rides the top-level
    // allowPrivateNetworking field, not psd.
    return undefined
  }
  if (isAzure) {
    if (azureData.deploymentMode === 'pool') {
      // Pool mode: the deployment names become the connection's published
      // models; each request routes to this resource with the model as the
      // deployment (upstream 0641ab75).
      return {
        azureEndpoint: azureData.azureEndpoint,
        apiVersion: azureData.apiVersion,
        deploymentMode: 'pool',
        enabledModels: azureData.deploymentNames
          .split(',')
          .map((s: string) => s.trim())
          .filter(Boolean),
        organization: azureData.organization,
      }
    }
    return {
      azureEndpoint: azureData.azureEndpoint,
      apiVersion: azureData.apiVersion,
      deployment: azureData.deployment,
      organization: azureData.organization,
    }
  }
  if (usesAwsCredentialForm) {
    return {
      accessKeyId: awsData.accessKeyId.trim(),
      profile: awsData.profile.trim(),
      // The session token is a credential, so it is written but never echoed back to
      // the edit form. A static ASIA… key without it fails with a clear message.
      ...(awsData.sessionToken.trim() ? { sessionToken: awsData.sessionToken.trim() } : {}),
      ...(awsData.region.trim() ? { region: awsData.region.trim() } : {}),
    }
  }
  if (isCloudflareAi) {
    return { accountId: cloudflareAccountId }
  }
  if (hasProviderRegions && region) {
    return { region }
  }
  if (providerId === 'deepseek-web' && formDeepSeekCookie.trim()) {
    // The site's own session cookie. It is a credential: the WAF reads it,
    // and the server seals it with the rest.
    return { deepSeekCookie: formDeepSeekCookie.trim() }
  }
  if (isOpenDesign && formOpenDesignControlKey.trim()) {
    // Dual-key auth: the runtime key lives in apiKey; the account sign-in
    // control key (vela_ctrl_…) goes into providerSpecificData so the usage
    // plane can read the Design Plan allowance without touching model traffic.
    return { controlKey: formOpenDesignControlKey.trim() }
  }
  return undefined
}

/** Compatible nodes carry their pinned model as providerSpecificData.assignedModel. */
export function providerSpecificDataForSave(
  input: AddConnectionFormInput
): Record<string, unknown> | undefined {
  const { isCompatible, formDefaultModel } = input
  const base = buildProviderSpecificData(input)
  const assignedModel = isCompatible ? formDefaultModel.trim() : ''
  if (!assignedModel) return base
  return { ...base, assignedModel }
}
