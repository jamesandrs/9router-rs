export async function clientPingUrl(url: string): Promise<boolean> {
  if (!url) return false
  for (const path of ['/health', '/api/health']) {
    try {
      const controller = new AbortController()
      const timeoutId = setTimeout(() => controller.abort(), 5000)
      const res = await fetch(`${url}${path}`, {
        mode: 'cors',
        cache: 'no-store',
        signal: controller.signal,
      })
      clearTimeout(timeoutId)
      if (res.ok) return true
    } catch {
      // try the next path
    }
  }
  return false
}

// The rotation notice, or null when the URL has not changed. A quick tunnel
// rotates its hostname on every reconnect, and the stable alias absorbs it —
// so the only thing that breaks is an address the operator copied by hand
// earlier. This surfaces that case instead of leaving the old URL to fail
// silently in whatever client it was pasted into.
export function tunnelRotationFor(previousUrl: string, url: string, rotatedAt: string) {
  if (!previousUrl || !url) return null
  if (previousUrl === url) return null
  let when = ''
  if (rotatedAt) {
    const then = new Date(rotatedAt)
    if (!Number.isNaN(then.getTime())) {
      const mins = Math.round((Date.now() - then.getTime()) / 60000)
      when = mins < 1 ? 'just now' : mins < 60 ? `${mins} min ago` : `${Math.round(mins / 60)}h ago`
    }
  }
  return { previous: previousUrl, when }
}

// What the amber row says while the endpoint is unreachable.
//
// The three cases read the same from the dashboard but mean different things:
// a tunnel that has never answered is still starting, one that answered and
// stopped is reconnecting, and one whose connector is alive but endpoint is
// dead is stuck — that last one is what the origin repair fixes, and telling
// the operator to "wait" would waste their time.
export function tunnelConnectingLabelFor(
  starting: boolean,
  everReachable: boolean,
  connectionState: string,
  running: boolean
) {
  if (starting) return 'Tunnel start in progress...'
  if (everReachable) return 'Tunnel reconnecting...'
  if (connectionState === 'connecting' && running)
    return 'Tunnel connected but not answering — check the origin port'
  return 'Tunnel checking...'
}

// Whether the form differs from the running tunnel. A change means Start has
// to tear the current tunnel down and build a new one, which is disruptive
// enough to confirm first. The token is compared too, because a rotated
// connector token is a real change even when nothing else moved.
export interface ActiveTunnelConfig {
  mode: string
  shortId: string
  customDomain: string
  token: string
}

export function tunnelConfigChangedFor(
  active: ActiveTunnelConfig | null,
  enabled: boolean,
  mode: string,
  shortId: string,
  customDomain: string,
  token: string
) {
  if (!active || !enabled) return false
  const a = active
  return (
    a.mode !== mode ||
    a.shortId !== (mode === 'quick' ? shortId.trim() : '') ||
    a.customDomain !== (mode === 'quick' ? '' : customDomain.trim()) ||
    (mode === 'named' && a.token !== token.trim())
  )
}
