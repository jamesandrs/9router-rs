# Code Review Checklist

Load only when reviewing code/diffs. Scan all 5 areas concisely; omit empty sections.

## Order & Triage
1. **Correctness & boundaries:** side effects, `null` leaks, unvalidated inputs/dates, swallowed errors, missing timeouts, leaky vendor types, raw DOM/unstable JSON past edge parser.
2. **Naming & abstraction:** vague names, magic domain numbers, mixed abstraction, flag args.
3. **Structure:** >2-level nesting, multi-purpose functions, `getB().getC()` train wrecks, parallel arrays, mixed wiring/logic, low cohesion.
4. **Dead weight:** commented-out code, dead helpers, copy-paste logic, redundant comments.
5. **Patterns:** premature 1-impl interface/factory, or conditionals past rule of three.

## Format
List all concrete findings concisely (do not cap findings at 3 lines); omit empty sections. Format: `file:line — issue → fix`.
- **`Must Fix`:** active bugs, resource leaks, races, broken boundaries, a11y regressions (demote speculative guards on static data).
- **`Clean Code` / `Over-engineering`:** naming, structure, premature abstractions.
- **`Nits`:** cap at **top 3–5**; omit trivia. If clean, say so in 1 line.
- **Rules:** Boy Scout scale; respect repo style; no dynamic config for static values (YAGNI).
- **Spot-checks (when relevant):** UI = semantic `<button>` over clickable `<div>`, `aria-label`, `prefers-reduced-motion`/dt, cleanup, scoped CSS; Backend = boundary validation, `try/finally` disposal, idempotency/tx, bounded async.
