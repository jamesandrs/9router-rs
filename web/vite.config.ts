import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { svelte } from '@sveltejs/vite-plugin-svelte'
import tailwindcss from '@tailwindcss/vite'
import { defineConfig } from 'vitest/config'

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const appVersion = (() => {
  // 9router-rs has no VERSION file; the workspace Cargo.toml is the
  // version source of truth (web/package.json version mirrors it).
  try {
    const cargo = fs.readFileSync(path.resolve(__dirname, '../Cargo.toml'), 'utf-8')
    return cargo.match(/^version = "([^"]+)"/m)?.[1] ?? ''
  } catch {
    return ''
  }
})()

export default defineConfig({
  define: {
    __APP_VERSION__: JSON.stringify(appVersion),
  },
  plugins: [svelte(), tailwindcss()],
  server: {
    proxy: {
      '/api': 'http://127.0.0.1:20128',
      '/v1': 'http://127.0.0.1:20128',
      '/bansos-go': 'http://127.0.0.1:20128',
      '/health': 'http://127.0.0.1:20128',
    },
  },
  build: {
    // The dashboard is served to the operator's own modern browser from the
    // gateway binary; there is no legacy-browser audience to transpile for.
    target: 'esnext',
    // Rolldown's native minifier, pinned explicitly so a default change
    // cannot silently swap in a slower/weaker one.
    minify: 'oxc',
    cssMinify: 'lightningcss',
    cssTarget: 'esnext',
    sourcemap: false,
    // Native <link rel="modulepreload"> is universal in esnext browsers; the
    // polyfill would be dead bytes in the entry chunk.
    modulePreload: { polyfill: false },
    // scripts/precompress.ts reports the real brotli sizes; vite's gzip
    // estimate only slows the build down.
    reportCompressedSize: false,
    // Never inline assets as base64: every asset is embedded in the binary
    // and precompressed, so inlining only inflates the JS chunk (+33% before
    // compression) and defeats per-file caching.
    assetsInlineLimit: 0,
    rolldownOptions: {
      // Service worker is a second entry emitted unhashed at root
      // scope (/sw.js); pwa.ts registers that exact path.
      input: {
        main: path.resolve(__dirname, 'index.html'),
        sw: path.resolve(__dirname, 'src/sw.ts'),
      },
      output: {
        entryFileNames: (chunk) =>
          chunk.name === 'sw' ? 'sw.js' : 'assets/[name]-[hash].js',
        codeSplitting: {
          groups: [
            {
              // shared/lib/models.ts is a ~195 kB static model catalog shared by
              // the connections/combos/palette chunks. Left alone, rolldown
              // hoists shared lazy modules into the entry chunk, which put
              // the catalog (and the entry) over the 500 kB warning and on
              // the initial download. As its own group it loads on first
              // use of a view that needs it and caches independently.
              name: 'model-catalog',
              test: /src[\\/]shared[\\/]lib[\\/]models\.ts$/,
              priority: 10,
              includeDependenciesRecursively: false,
            },
          ],
        },
      },
    },
    // Tab views are dynamic-import chunks (src/app/App.svelte). If a future
    // view crosses the 500 kB warning, split that view — do not raise
    // chunkSizeWarningLimit.
  },
  test: {
    include: ['src/**/*.test.ts', 'scripts/**/*.test.ts'],
    exclude: ['**/node_modules/**', '**/dist/**'],
    environment: 'node',
    // Several suites vi.mock modules / stub globals (client, pools, totp,
    // clipboard, sseReconnect); isolate:false would leak those across files.
    isolate: true,
  },
})
