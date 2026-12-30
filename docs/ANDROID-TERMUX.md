# Android / Termux

The supported install is the cross-compiled `aarch64-linux-android`
binary (release/CI artifact) — entry-level devices compile slowly,
and BoringSSL makes an on-device build heavier still. Building on
device is documented at the end for when no artifact fits.

## Install a downloaded binary (fish)

Note `~/9router-rs` may be a repo checkout — download under a
different name, verify the checksum before running anything, and
keep the previous known-good binary for rollback:

```fish
cd $TMPDIR; and curl -L -o 9router-rs-bin <download-url>
echo '<sha256>  9router-rs-bin' | sha256sum -c -
chmod +x 9router-rs-bin; and ./9router-rs-bin doctor
9router-rs stop
cp 9router-rs-bin $PREFIX/bin/9router-rs
9router-rs start --bg
curl -s localhost:20128/health; echo
curl -s http://127.0.0.1:20128/v1/models | head -c 300; echo
```

Provenance: a checksum received through a separate channel is the
minimum. The CI artifact path also carries a GitHub build-provenance
attestation (Sigstore) tying the binary to repo + commit + workflow:

```bash
gh attestation verify 9router-rs -R jamesandrs/9router-rs
```

Builds are "repeatable", not "reproducible", until two clean builds
hash identically — do not claim more.

## Lifecycle gotchas

- State defaults to `~/.9router-rs`, so `start --bg` / `stop` /
  `status` agree on the pid file with no env setup. If
  `ROUTER_DATA_DIR` is set, every lifecycle command needs the same
  value or the pid file is missed, the old binary keeps running,
  and copying a rebuilt binary over it fails with `Text file busy`
  — stop first, then `cp`, then start.
- Log: `$HOME/.9router-rs/9router-rs.log` (under the data dir).
- A free-lane 429 `FreeUsageLimitError` is an IP/identity quota
  verdict, not a build verdict: retry on another network or after
  the cooldown. Compare against a known-good lane on the same
  network, back to back, before calling a lane broken.
- Dashboard: `http://127.0.0.1:20128/dashboard`. Health is
  `GET /health` (there is no `/healthz`).

## Cross-build gotchas (sandbox and CI alike)

- Do NOT set `CC`/`CXX`: `btls-sys` presets `CMAKE_C_COMPILER`
  from them and breaks its NDK toolchain-file configure
  (`FindThreads` failure). Unset, the toolchain picks its clang.
- The final link needs the NDK's static libc++ (`std::__ndk1`).
  Point `-L` at an isolated dir containing only
  `libc++_static.a`/`libc++abi.a`; pointing at the sysroot lib dir
  makes `-lc` resolve to static `libc.a` (undefined
  `pthread_atfork` at link). Scope it to the target via cargo
  config, because `RUSTFLAGS` would also poison build scripts.

## Build on Termux (fish)

Prerequisites: an Android NDK with `ANDROID_NDK_HOME` set
(`btls-sys` needs it for the bindgen sysroot even on native Termux)
and Termux `clang` for `libclang`:

```fish
pkg install rust git clang
git clone https://github.com/jamesandrs/9router-rs
cd 9router-rs
mkdir -p ~/ndk-cxx .cargo
cp $ANDROID_NDK_TOOLCHAINS/sysroot/usr/lib/aarch64-linux-android/libc++_static.a $ANDROID_NDK_TOOLCHAINS/sysroot/usr/lib/aarch64-linux-android/libc++abi.a ~/ndk-cxx/
printf '[target.aarch64-linux-android]\nrustflags = ["-L", "%s/ndk-cxx", "-l", "static=c++_static", "-l", "static=c++abi"]\n' $HOME > .cargo/config.toml
env LIBCLANG_PATH=$PREFIX/lib cargo build --release -p router-cli
```

(`ANDROID_NDK_TOOLCHAINS` =
`$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-arm64` for the
bionic NDK.) BoringSSL (`btls`) builds C++ — the first build is slow
and needs storage headroom. A plain cargo build embeds no dashboard
bundle; build `web/` first (see [../web/README.md](../web/README.md))
if the device needs the real UI.
