<script lang="ts">
  import type { SafeHtml } from '../lib/markdown'

  // The single raw-HTML insertion site in the dashboard. The prop is branded
  // SafeHtml, which only renderMarkdown (shared/lib/markdown) can produce:
  // raw HTML is escaped and URL schemes are filtered there. A plain string
  // — model output, remote release notes, imported preset text — does not
  // typecheck into this component, so unsanitized markup cannot reach the
  // DOM by accident. Render markdown with renderMarkdown and pass the
  // result here; never widen this prop to string.
  let { html = null }: { html?: SafeHtml | null } = $props()
</script>

{#if html}
  {@html html}
{/if}
