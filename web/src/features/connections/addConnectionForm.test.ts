import { describe, expect, it } from 'vitest'
import {
  OLLAMA_LOCAL_BASE,
  buildProviderSpecificData,
  credentialLabelFor,
  type AddConnectionFormInput,
} from './addConnectionForm'

function input(overrides: Partial<AddConnectionFormInput>): AddConnectionFormInput {
  return {
    providerId: 'ollama-local',
    isMistral: false,
    formMistralUsageType: 'vibe',
    isOllamaLocal: true,
    ollamaLocalOptIn: true,
    isAzure: false,
    azureData: {
      azureEndpoint: '',
      apiVersion: '',
      deployment: '',
      deploymentMode: 'fixed',
      deploymentNames: '',
      organization: '',
    },
    usesAwsCredentialForm: false,
    awsData: { accessKeyId: '', sessionToken: '', profile: '', region: '' },
    isCloudflareAi: false,
    cloudflareAccountId: '',
    hasProviderRegions: false,
    region: '',
    formDeepSeekCookie: '',
    isOpenDesign: false,
    formOpenDesignControlKey: '',
    isCompatible: false,
    formDefaultModel: '',
    ...overrides,
  }
}

describe('ollama-local add form', () => {
  it('locks the loopback base and sends no baseUrl in psd', () => {
    expect(OLLAMA_LOCAL_BASE).toBe('http://127.0.0.1:11434/v1')
    // Opt-in rides top-level allowPrivateNetworking;
    // providerSpecificData carries nothing (no host URL
    // the server could be tricked into dialing).
    expect(buildProviderSpecificData(input({}))).toBeUndefined()
    expect(buildProviderSpecificData(input({ ollamaLocalOptIn: false }))).toBeUndefined()
  })

  it('labels the credential as a local connection, not an API key', () => {
    expect(
      credentialLabelFor({
        isMistral: false,
        formMistralUsageType: 'vibe',
        isDeepSeekWeb: false,
        isCookie: false,
        providerId: 'ollama-local',
      })
    ).toBe('Local connection')
  })
})

describe('ovh add form', () => {
  it('labels the credential an optional API key (blank = anonymous)', () => {
    expect(
      credentialLabelFor({
        isMistral: false,
        formMistralUsageType: 'vibe',
        isDeepSeekWeb: false,
        isCookie: false,
        providerId: 'ovh',
      })
    ).toBe('API Key (optional)')
  })
})
