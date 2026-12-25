/**
 * Live Overview data shaping for AnalyticsView.
 *
 * The component owns fetching, the SSE stream and rendering; these pure
 * functions own how a stream payload, the combo list and the provider
 * nodes are folded into what the panels draw.
 */
import type { ProviderNode } from '../../api/client'
import type { RecentRequestItem } from './types'

// mergeRecent unions an incoming SSE list with what is on screen. The SSE
// stream carries only this process's in-memory ring, so a plain replace
// collapses the DB-backed list (20 rows after a REST load) down to the few
// rows seen since the last restart — the list visibly blinks and rows below
// vanish. Union + dedupe + newest-first keeps rows the stream has not seen.
export function mergeRecent(
  prev: RecentRequestItem[] | undefined,
  next: RecentRequestItem[] | undefined
): RecentRequestItem[] {
  const byKey = new Map<string, RecentRequestItem>()
  const keyOf = (r: RecentRequestItem) =>
    `${r.model}|${r.provider}|${r.promptTokens}|${r.completionTokens}|${(r.timestamp || '').slice(0, 16)}`
  for (const r of prev || []) byKey.set(keyOf(r), r)
  for (const r of next || []) byKey.set(keyOf(r), r)
  return [...byKey.values()]
    .sort((a, b) => (b.timestamp || '').localeCompare(a.timestamp || ''))
    .slice(0, 20)
}

export interface ComboDef {
  name: string
  members: string[]
  strategy?: string
}

export function parseComboDefs(rows: unknown): ComboDef[] {
  return (Array.isArray(rows) ? rows : [])
    .map((c: any) => {
      let members: string[] = []
      try {
        const raw = typeof c?.models === 'string' ? JSON.parse(c.models) : c?.models
        if (Array.isArray(raw)) members = raw.map((m: any) => String(m))
      } catch {
        members = []
      }
      return { name: String(c?.name ?? ''), members, strategy: String(c?.strategy ?? '') }
    })
    .filter((c: { name: string }) => c.name !== '')
}

export function nodeNameIndex(providerNodes: ProviderNode[]): Map<string, string> {
  const m = new Map<string, string>()
  for (const n of providerNodes || []) {
    if (n?.id && n?.name) {
      m.set(n.id, n.name)
      // Also index by lowercased id so lookups from lowercased keys still match
      m.set(n.id.toLowerCase().trim(), n.name)
    }
  }
  return m
}
