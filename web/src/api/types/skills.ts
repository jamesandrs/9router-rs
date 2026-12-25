// One live agent-skills search hit. Mirrors dashboard.SkillSearchResult; only
// the fields the dashboard renders are passed through from GitHub.
export interface SkillSearchHit {
  name: string
  fullName: string
  description: string
  url: string
  stars: number
  owner: string
  avatar: string
}

// One curated cold-start entry of the agent-skills featured list.
export interface FeaturedSkill {
  name: string
  repo: string
  why: string
  install: string
}
