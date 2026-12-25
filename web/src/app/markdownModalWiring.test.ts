/**
 * ChangelogModal and UpdateModal render markdown that is not same-origin
 * trusted (getChangelog falls back to raw.githubusercontent.com; release
 * notes are copied verbatim from the remote update feed) into {@html}.
 * There is no component-test harness under bun:test to mount the modals,
 * so the wiring is pinned by a source scan: both must go through
 * shared/lib/markdown (escapes raw HTML, drops script URLs) and neither may touch
 * the global marked instance; the hardening contract itself is unit-tested
 * in web/src/shared/lib/markdown.test.ts.
 */

import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, test } from 'vite-plus/test'

for (const [file, path] of [
  ['ChangelogModal.svelte', join(import.meta.dirname, 'ChangelogModal.svelte')],
  ['UpdateModal.svelte', join(import.meta.dirname, '..', 'components', 'UpdateModal.svelte')],
] as const) {
  describe(`${file} markdown wiring`, () => {
    const source = readFileSync(path, 'utf8')

    test('renders through lib/markdown, not the global marked instance', () => {
      expect(source).toContain("from '../shared/lib/markdown'")
      expect(source).toContain('renderMarkdown(')
      expect(source).not.toContain('marked.parse')
      expect(source).not.toContain('marked.setOptions')
      expect(source).not.toContain("from 'marked'")
    })
  })
}
