# Maintainer checklist

One-time GitHub settings that cannot live in the repo tree:

- [ ] Description: `9Router rewritten in Rust — free + API-key + OAuth providers behind one OpenAI/Anthropic-compatible endpoint, ported under rust-anything parity gates`
- [ ] Topics: `rust`, `llm-gateway`, `ai-gateway`, `openai-proxy`,
      `anthropic`, `9router`, `opencode`, `kilo-code`, `actix-web`, `tokio`
- [ ] Social preview image: `assets/logo.png` (regenerate from
      `assets/logo.svg` if missing — only the SVG is committed)
- [ ] Private vulnerability reporting: on (SECURITY.md depends on it)
- [ ] Dependabot alerts + security updates: on (version updates are
      configured in `.github/dependabot.yml`: cargo, web/Bun, Actions)
- [ ] Branch protection on `main` **without** a PR requirement — the
      workflow is direct-to-main, so requiring PRs would break it.
      Protect against force-pushes and branch deletion only; CI is
      manual-dispatch, so no required status checks
- [ ] Actions: workflow permissions read-only by default (workflows
      declare their own), no cache storage

## Release checklist

Device before tag, smoke after publish, rollback always possible:

1. `just update` (latest everything: `cargo update`, web
   `bun update` review) and fix forward. Held bumps get their
   reason in `docs/PORTING.md`.
2. Roll `CHANGELOG.md`: `## Unreleased` → `## X.Y.Z — YYYY-MM-DD`,
   keeping the Added/Changed/Fixed/Removed/Security sections
   user-facing net effect only. The heading must start with
   `## X.Y.Z` — the release workflow extracts that section as the
   notes.
3. Bump `workspace.package.version` in `Cargo.toml` to `X.Y.Z`
   (and `web/package.json` `version` to match).
4. `scripts/release-check.sh vX.Y.Z` — tag, version, and changelog
   section must agree; docs within size limits.
5. `scripts/check.sh` green locally (fmt, clippy pedantic, tests,
   cargo-deny, release build, `doctor` smoke), plus
   `cd web && bun run check && bun run test`. Fresh isolated
   data-dir `serve` smoke: `/health`, `/dashboard`, `/v1/models`,
   one chat per lane family being released.
6. **Device leg before tagging:** install the exact release
   candidate on the Android/Termux device
   ([ANDROID-TERMUX.md](ANDROID-TERMUX.md)): checksum verified,
   `doctor` clean, dashboard loads, Zen/Kilo chat answers, Warp
   rotation if it changed. No tag on a candidate the device has
   not run.
7. Tag `vX.Y.Z` and push the tag. The release workflow builds the
   dashboard, builds each target, packages
   `9router-rs-vX.Y.Z-<target>.tar.gz` / `.zip` containing the
   binary + `README.md` + `LICENSE` + `NOTICE`, writes a
   `.sha256` per archive, and publishes the release with the
   changelog section as notes.
8. **Post-publish smoke:** download one published archive, verify
   `sha256sum -c`, unpack to a clean directory, `doctor` +
   `serve` + `/health` + `/dashboard` + one chat. Confirm the
   release notes rendered and every archive + checksum is attached.
9. Announce only after the smoke passes.

**Rollback:** releases are immutable — never move or reuse a tag.
If a published release is bad, mark it pre-release/withdrawn in
the GitHub UI, tell users to stay on (or return to) the previous
version (state in `~/.9router-rs` is kept; swapping the binary
back is the downgrade), fix forward, and ship `X.Y.Z+1` through
the same checklist. Keep the previous known-good binary on device
until the new one passes its device leg.

## Workflow changes a maintainer must push

Workflow files cannot be edited through the connector (403), so
the exact changes needed live here until a maintainer pushes them
and deletes the applied items:

1. **`.github/workflows/release.yml` — ship `NOTICE` in archives.**
   Unix package step: `cp target/release/9router-rs README.md LICENSE "$name/"`
   → add `NOTICE`. Windows package step:
   `Copy-Item target/release/9router-rs.exe, README.md, LICENSE $name/`
   → add `NOTICE`. (RTK Apache-2.0 and usque-rs MIT attribution
   must travel with the binary; the changelog already promises it.)
2. **`.github/workflows/release.yml` — pin the toolchain.** Replace
   `dtolnay/rust-toolchain@stable` with the exact channel from
   `rust-toolchain.toml` (currently `1.100.1`, e.g.
   `dtolnay/rust-toolchain@1.100.1`), bumped together with
   `rust-toolchain.toml` and the `Dockerfile` builder image. Same
   change in `ci.yml` (keep `components: rustfmt, clippy`).
3. **`.github/workflows/release.yml` — tag/version/changelog guard.**
   Add before the build steps (or as a first job the build needs):
   `scripts/release-check.sh "${GITHUB_REF_NAME}"` on tag pushes,
   so a mismatched tag fails before anything is packaged. Guard it
   with `if: startsWith(github.ref, 'refs/tags/v')` so manual
   dispatch still builds.
4. **`.github/workflows/release.yml` — stale comment.** The header
   says Android joins the matrix "when its BoringSSL cross-build is
   proven locally (see docs/ROADMAP.md)"; ROADMAP.md is deleted and
   the Android artifact workflow exists. Either add the
   `aarch64-linux-android` target to the release matrix (reusing
   `android-artifact.yml`'s NDK/libc++ setup) or rewrite the
   comment to point at `docs/ANDROID-TERMUX.md` and say Android
   ships via the artifact workflow, not the release matrix.
5. **`.github/workflows/ci.yml` — docs guard.** Add
   `scripts/release-check.sh` as an early step so PORTING/CHANGELOG
   size limits and version/changelog consistency are confirmed in
   CI, not only locally.
6. **Actions pinning.** `release.yml`/`ci.yml` use floating
   `actions/checkout@v7.0.1`, `actions/upload-artifact@v7.0.2`,
   `actions/download-artifact@v8.0.2` while setup-bun is
   SHA-pinned; SHA-pin the rest (Dependabot's github-actions
   ecosystem keeps them current) for consistency with the
   attestation story.
