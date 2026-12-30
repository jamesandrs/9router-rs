## What

<!-- One unit of work. Link the status/gap row in docs/PORTING.md if this ports behavior. -->

## Parity evidence (required for ported behavior)

- [ ] rust-anything recording created from the per-lane source (synthetic inputs only)
- [ ] `rust-anything diff` clean
- [ ] `rust-anything gate` passed — paste the summary, including what the recording did **not** cover
- [ ] `docs/PORTING.md` status/gaps updated in this PR (final state only, no diary)

## Checks

- [ ] Local evidence stated: fresh isolated data-dir `serve` smoke over the affected legs (API + `doctor`)
- [ ] `just check` green locally (fmt, clippy pedantic, tests, cargo-deny); web `bun run check` + `bun run test` if the UI moved
- [ ] Dependencies at latest release; any held bump explained in `docs/PORTING.md`
- [ ] Docs/README/CHANGELOG updated in the same change (CHANGELOG: user-facing net effect only)

## Notes

<!-- Trade-offs, held bumps, device validation still owed, follow-ups. -->
