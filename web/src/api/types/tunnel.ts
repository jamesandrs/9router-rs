export interface TunnelStatusResponse {
  tunnel?: {
    enabled?: boolean
    settingsEnabled?: boolean
    tunnelUrl?: string
    publicUrl?: string
    running?: boolean
    state?: string
    /** An enable is in flight; a second start would 409. */
    reconnecting?: boolean
    mode?: string
    shortId?: string
    customDomain?: string
    token?: string
    cfApiToken?: string
    previousUrl?: string
    rotatedAt?: string
    workerUrl?: string
    reachable?: boolean
    everReachable?: boolean
    connectingLabel?: string
  }
  tailscale?: {
    enabled?: boolean
    settingsEnabled?: boolean
    tunnelUrl?: string
    running?: boolean
    loggedIn?: boolean
    installed?: boolean
    reachable?: boolean
    everReachable?: boolean
    authUrl?: string
    authMode?: string
    authKey?: string
    statusText?: string
    repairTunnelOrigin?: boolean
  }
  download?: {
    downloading?: boolean
    progress?: number
  }
}
