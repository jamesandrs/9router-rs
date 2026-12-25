/**
 * CustomModelBatchEntry is one line of a bulk save. Capabilities travel per entry
 * even though the dashboard sends them uniformly for the whole paste (D10): the
 * endpoint stays general, and a caller that already holds per-entry values is not
 * forced to collapse them into one set.
 */
export interface CustomModelBatchEntry {
  id: string
  name?: string
  type?: string
  vision?: boolean
  reasoning?: boolean
  contextWindow?: number
  maxOutput?: number
}
