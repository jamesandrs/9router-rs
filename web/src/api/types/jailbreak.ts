/** Jailbreak: the default injected document (upstream decolua/9router parity). */
export interface JailbreakDoc {
  prompt: string
  geminiSafety: boolean
  source?: string
  /** Instruction-file convention: AGENTS, SOUL, PERSONA, LOAD, … */
  kind?: string
  id?: string
  name?: string
  /** Models matching one of these rules resolve to this preset. */
  keywords?: JailbreakKeyword[]
  /** Models matching one of these rules never get this preset. */
  excludes?: JailbreakKeyword[]
  /** Explicit on/off switch. An absent value on a synced preset means off. */
  enabled?: boolean
  /** Operator arrangement position in the preset list. */
  order?: number
  /**
   * Where the prompt lands in the outbound body. "" and "system" prepend it as
   * the system prompt (the default a legacy or imported preset keeps);
   * "append" places it after the original content.
   */
  position?: string
  /**
   * What kind of turn the prompt travels as. "" sends it as a system prompt;
   * "chat" sends it as a scripted trailing user turn for endpoints with no
   * system prompt slot.
   */
  mode?: string
  /**
   * Scope of one client API key: empty is every key, a non-empty id makes this
   * preset visible only to requests that present that key. The resolver
   * prefers a key-scoped match over the global one.
   */
  apiKeyId?: string
  /** RFC3339 UTC stamp the store filled on first write. */
  createdAt?: string
  /** RFC3339 UTC stamp of the last write. */
  updatedAt?: string
  /**
   * Provenance of a preset the auto-sync worker wrote: the repository it came
   * from ("owner/repo@ref") and the file inside it. A preset carrying both is
   * rewritten by every pass of that source; one carrying neither was typed,
   * uploaded or imported by hand and sync never touches it.
   */
  syncOrigin?: string
  syncPath?: string
}

/** One GitHub collection the preset library auto-syncs from. */
export interface JailbreakSyncSource {
  id: string
  /** Anything the GitHub import accepts: owner/repo, a GitHub URL, or a raw file URL. */
  target: string
  /** Branch, tag or sha to follow. Empty follows the repository default. */
  ref?: string
  /** Paused sources are kept and never fetched. */
  enabled: boolean
  /** Label the panel shows; derived from the target when absent. */
  name?: string
  lastSyncAt?: string
  lastError?: string
  lastResult?: JailbreakSyncResult
}

/** What one pass of one source did. */
export interface JailbreakSyncResult {
  written: number
  updated: number
  orphaned: number
  failed: number
  files?: JailbreakSyncFile[]
}

/** One file of one pass. */
export interface JailbreakSyncFile {
  path: string
  preset?: string
  /** "written" | "updated" | "unchanged" | "orphaned" | "failed" */
  action: string
  reason?: string
}

/**
 * One model filter rule, shared by the include and exclude lists.
 * `mode` is `word` (default, whole token), `partial` (substring) or `regex`.
 */
export interface JailbreakKeyword {
  text: string
  mode?: string
}

/** One model's binding: whether injection is armed and which preset it uses. */
export interface JailbreakModelConfig {
  enabled: boolean
  presetId: string
  /** Empty is every key; a key-scoped binding outranks the same model's global one. */
  apiKeyId?: string
}

/** The global exclude list: models matching these rules are never injected. */
export interface JailbreakExcludes {
  excludes: JailbreakKeyword[]
}

/** One preset a GitHub import wrote. */
export interface JailbreakImportEntry {
  id: string
  name: string
  path: string
  /** Instruction-file convention: AGENTS, SOUL, PERSONA, LOAD, … */
  kind?: string
  keywords: string[]
}

/** One file a GitHub import skipped, with the reason. */
export interface JailbreakImportRefusal {
  path: string
  reason: string
}

/** The result of importing a prompt collection from GitHub. */
export interface JailbreakImportResult {
  ok: boolean
  source: string
  imported: JailbreakImportEntry[]
  refused: JailbreakImportRefusal[]
}

/** Why one model id resolved (or did not resolve) to a preset. */
export interface JailbreakMatch {
  injected: boolean
  /** global-exclude | exact-binding | key-binding | keyword | preset-exclude | no-match */
  reason: string
  presetId?: string
  presetName?: string
  keyword?: string
  matchedId?: string
  detail?: string
}
