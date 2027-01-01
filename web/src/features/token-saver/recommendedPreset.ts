import type { Settings } from '../../api/client'

/**
 * The recommended token-saver stack, as one list.
 *
 * This is the single source for both sides of the "Apply Recommended"
 * card: the header/guide render these entries, and the apply payload is
 * derived from the same entries. A plugin listed as recommended can
 * therefore never be omitted from — or disabled by — the apply payload
 * (the ADHD regression: listed in the guide, hardcoded
 * `adhdEnabled: false` in the payload).
 */
export interface RecommendedPlugin {
  /** Plugin id, matching its `<id>Enabled` settings field. */
  id: 'rtk' | 'caveman' | 'adhd'
  /** Short name for the "Combine A + B + C" header line. */
  label: string
  /** Guide card heading. */
  title: string
  icon: string
  iconClass: string
  desc: string
  /** Settings written when the preset is applied. */
  settings: Partial<Settings>
}

export const RECOMMENDED_PLUGINS: RecommendedPlugin[] = [
  {
    id: 'rtk',
    label: 'RTK',
    title: 'RTK (Terminal Output)',
    icon: 'terminal',
    iconClass: 'text-primary',
    desc: 'Compresses raw bash logs, git diffs, package manager output, and compiler errors before they enter the prompt. Savings vary by output and are measured in Compression Analytics.',
    settings: { rtkEnabled: true },
  },
  {
    id: 'caveman',
    label: 'Caveman',
    title: 'Caveman (Linguistic Economy)',
    icon: 'compress',
    iconClass: 'text-secondary',
    desc: 'Instructs the model to discard polite filler, pleasantries, and redundant framing, reducing output token bloat. Includes Auto-Clarity bypass for safety.',
    settings: { cavemanEnabled: true, cavemanLevel: 'caveman' },
  },
  {
    id: 'adhd',
    label: 'ADHD',
    title: 'ADHD (Action-First Format)',
    icon: 'format_list_numbered',
    iconClass: 'text-success',
    desc: 'Enforces structured action steps, numbered workflows under 2 minutes, and zero conversational fluff. Perfect pair with Caveman for coding.',
    settings: { adhdEnabled: true, adhdLevel: 'full' },
  },
]

/**
 * Modules the guide explicitly recommends keeping off (cache-friendliness
 * tip). Applied alongside the recommended stack; never part of it.
 */
export const RECOMMENDED_OFF: Partial<Settings> = {
  ponytailEnabled: false,
  headroomEnabled: false,
}

/** Apply payload derived from the listed recommendations — same set. */
export function recommendedSettingsPatch(): Partial<Settings> {
  const patch: Partial<Settings> = {}
  for (const plugin of RECOMMENDED_PLUGINS) Object.assign(patch, plugin.settings)
  return { ...patch, ...RECOMMENDED_OFF }
}

/** "RTK + Caveman + ADHD" for the card header, from the same list. */
export function recommendedLabels(): string {
  return RECOMMENDED_PLUGINS.map((plugin) => plugin.label).join(' + ')
}
