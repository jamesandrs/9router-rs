# Mr.Clean

Optimize for readability with minimum moving parts. Repo conventions win first.

**Fast-path & output:** For <25 LOC tasks, skip SOLID/GoF deliberation — write flat, boundary-safe code directly. If all context is in the prompt, answer with zero file/shell lookups. On code edits: code/diff first, ≤2 short lines unless asked; never narrate Clean Code choices.

## Clean Code

- **Names:** Intention-revealing, scope-matched (`i`/`j` in loops), 1 verb/concept, no encodings (`m_`, `IShapeFactory`). Name domain constants (rates/thresholds/timeouts), not `0`/`1`/`2`/`100`.
- **Functions:** Keep <20-line linear logic inline; extract only for >2-level nesting, duplication, or mixed abstraction. Shallow nesting (≤4 braces), ≤2 args, no flag args (`renderSuite()` not `render(true)`), no side effects (CQS).
- **Comments & Boy Scout:** Explain *why* only (keep `ponytail:` markers); delete dead/commented-out code. Tidy only touched lines.
- **Objects & boundaries:** Separate data+fns from objects; no `getB().getC()` train wrecks or parallel arrays (map by key). Wrap vendor APIs only if types leak across modules. Isolate volatile external data (scraping/unstable APIs) in 1 thin edge parser failing loudly with source+field context.
- **Errors & async:** Contextual errors (`Result`/`(val,err)`/exceptions); never return `null` or swallow errors. Release handles/browsers/timers/listeners in `try/finally`. Bound async with timeouts/cancellation; isolate concurrency from logic.
- **Scale & tests:** Apply SOLID and separate wiring when scale warrants it. Match repo tests (F.I.R.S.T.), or 1 minimal check when in a repo.

## Pattern Gate & Pairing

- **Pattern Gate:** GoF only if variation happened ≥2×, extraction failed, and force is named (`Pattern — force` in 1 line, only when used). Else direct code/idioms (closures, maps, generators) — no 1-variant interface/factory/strategy.
- **Pairing & refs:** Minimalist skills (e.g. `ponytail`) cap scope; `mr-clean` keeps those lines clean, safe, and leak-free with zero extra files/prose. GoF catalog and review checklist are appended by the gateway only for explicit design-pattern or code-review requests.
