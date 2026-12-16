import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import { readFileSync } from 'node:fs'

import { packages, installers } from './releases.mjs'

const snapshot = process.env.THREE_YIDDISH_APP_RELEASES
const releases = packages(
  snapshot ? JSON.parse(readFileSync(snapshot, 'utf8')) : [],
)
const scripts = installers(releases)
export default defineConfig({
  plugins: [
    vue(),
    {
      name: 'app-installers',
      generateBundle() {
        for (const [fileName, source] of Object.entries(scripts)) {
          this.emitFile({ type: 'asset', fileName, source: String(source) })
        }
      },
    },
  ],
  define: {
    __APP_RELEASES__: JSON.stringify(releases),
    ...Object.fromEntries(
      ['three', 'word'].map((name) => {
        const svg = readFileSync(
          new URL('./src/' + name + '.svg', import.meta.url),
          'utf8',
        )
        return [
          '__' + name.toUpperCase() + '__',
          JSON.stringify('data:image/svg+xml,' + encodeURIComponent(svg)),
        ]
      }),
    ),
  },
  server: { host: '127.0.0.1' },
  preview: { host: '127.0.0.1' },
})
