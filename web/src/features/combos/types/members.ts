/**
 * Member-list and smart-rule editing rules for CreateComboModal.
 *
 * The modal owns state and rendering; these pure functions own what an
 * edit does to the member list, which rule claims a member, and what a
 * valid combo name is.
 */
import type { SmartRule } from '../../../api/client'
import { DEFAULT_SMART_RULE_MAX_MEMBERS } from './smart'

export function newSmartRule(existingCount: number): SmartRule {
  return {
    id: `r${existingCount + 1}-${Date.now().toString(36)}`,
    pattern: '',
    mode: 'glob',
    effect: 'include',
    enabled: true,
    maxMembers: DEFAULT_SMART_RULE_MAX_MEMBERS,
    allKinds: false,
  }
}

// The rule that currently claims a model, so an exclusion lands on the rule
// that would otherwise re-add it. A model no rule claims is already a member
// and has nothing to exclude.
export function ruleOwningMember(rules: SmartRule[], member: string): SmartRule | undefined {
  return rules.find(
    (r) => r.effect !== 'exclude' && Array.isArray(r.resolved) && r.resolved.includes(member)
  )
}

export function withExcludedMember(owner: SmartRule, member: string): void {
  if (!Array.isArray(owner.excluded)) owner.excluded = []
  if (!owner.excluded.includes(member)) owner.excluded = [...owner.excluded, member]
}

export function sameMemberOrder(a: string[], b: string[]): boolean {
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false
  }
  return true
}

export function reorderedMembers(models: string[], from: number, to: number): string[] {
  const arr = [...models]
  const [moved] = arr.splice(from, 1)
  arr.splice(to, 0, moved)
  return arr
}

export function movedMember(models: string[], idx: number, delta: number): string[] | null {
  const arr = [...models]
  const target = idx + delta
  if (target < 0 || target >= arr.length) return null
  const temp = arr[idx]
  arr[idx] = arr[target]
  arr[target] = temp
  return arr
}

export function editedMember(models: string[], idx: number, draft: string): string[] | null {
  const trimmed = draft.trim()
  if (trimmed && trimmed !== models[idx]) {
    const arr = [...models]
    arr[idx] = trimmed
    return arr
  }
  return null
}

const VALID_NAME_REGEX = /^[a-zA-Z0-9_.-]+$/

/** The name error to show, or empty when the name is usable. */
export function comboNameError(name: string): string {
  if (!name.trim()) {
    return 'Name is required'
  }
  if (!VALID_NAME_REGEX.test(name.trim())) {
    return 'Only letters, numbers, -, _ and . allowed'
  }
  return ''
}
