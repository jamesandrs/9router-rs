// Trust inbox (issue #2664): one durable operator-visible event the bell reads.
export interface TrustEvent {
  id: number
  kind: string
  level: string
  subject: string | null
  title: string
  detail: string | null
  createdAt: string
  read: boolean
}

export interface NotificationsList {
  events: TrustEvent[]
  unread: number
}

export interface NotificationActionResult {
  ok: boolean
  cleared?: number
  id?: number
}
