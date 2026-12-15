import test from 'node:test'
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { execFileSync, spawnSync } from 'node:child_process'
import { mkdtempSync, writeFileSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { packages, installers } from '../releases.mjs'

const asset = {
  name: '3yiddish-app-linux-x86_64.AppImage',
  size: 4,
  state: 'uploaded',
  digest: 'sha256:' + createHash('sha256').update('good').digest('hex'),
}
const release = {
  draft: false,
  prerelease: false,
  tag_name: 'v1.10.0',
  assets: [asset],
}
test('only pinned stable native packages, newest per device', () => {
  const files = packages([
    release,
    { ...release, tag_name: 'v1.9.0' },
    { ...release, tag_name: 'v2.1.0', draft: true },
  ])
  assert.equal(files.length, 1)
  assert.equal(files[0].tag, release.tag_name)
  assert.deepEqual(
    installers(
      packages([
        { ...release, prerelease: true },
        { ...release, tag_name: '3.2.1' },
      ]),
    ),
    {},
  )
  assert.throws(() =>
    packages([{ ...release, assets: [{ ...asset, digest: 'oops' }] }]),
  )
  assert.deepEqual(
    packages([{ ...release, assets: [{ ...asset, name: asset.name + ';x' }] }]),
    [],
  )
  const win = installers(
    packages([
      {
        ...release,
        assets: [{ ...asset, name: '3yiddish-app-windows-aarch64.msi' }],
      },
    ]),
  )
  assert.match(win['install-app.ps1'], /windows-aarch64.msi' = @/)
  assert.equal(win['install-app.sh'], undefined)
})
test(
  'piped installer verifies before replacing Linux app',
  { skip: process.platform === 'win32' },
  () => {
    const dir = mkdtempSync(join(tmpdir(), '3y-install-'))
    try {
      const script = installers(packages([release]))['install-app.sh']
      const env = {
        ...process.env,
        HOME: dir,
        PATH: dir + ':' + process.env.PATH,
      }
      writeFileSync(
        join(dir, 'uname'),
        '#!/bin/sh\ncase "$1" in -s) echo Linux;; *) echo x86_64;; esac\n',
        { mode: 0o700 },
      )
      writeFileSync(
        join(dir, 'curl'),
        '#!/bin/sh\nwhile [ "$1" != -o ]; do shift; done\nprintf %s "$PAYLOAD" > "$2"\n',
        { mode: 0o700 },
      )
      execFileSync('sh', [], {
        input: script,
        env: { ...env, PAYLOAD: 'good' },
      })
      for (const payload of ['evil', 'short']) {
        assert.notEqual(
          spawnSync('sh', [], {
            input: script,
            env: { ...env, PAYLOAD: payload },
          }).status,
          0,
        )
        assert.equal(
          readFileSync(join(dir, '.local/bin/3yiddish-app'), 'utf8'),
          'good',
        )
      }
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  },
)

test('Android exposes only the stable universal APK, without desktop scripts', () => {
  const name = '3yiddish-app-android.apk'
  const files = packages([
    { ...release, assets: [name, 'unsigned.apk', '3Yiddish-debug.apk', 'rehearsal-only.apk']
      .map(name => ({ ...asset, name })) },
    { ...release, tag_name: 'v1.11.0', prerelease: true, assets: [{ ...asset, name }] },
  ])
  assert.deepEqual(files, [{
    name, tag: release.tag_name, os: 'android', arch: 'universal',
    size: asset.size, hash: asset.digest.slice(7),
  }])
  assert.deepEqual(installers(files), {})
})
