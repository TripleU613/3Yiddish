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
  assert.deepEqual(
    packages([
      {
        ...release,
        assets: [
          { ...asset, name: '3yiddish-app-windows-aarch64.msi' },
          { ...asset, name: '3yiddish-app-macos-aarch64.pkg' },
        ],
      },
    ]),
    [],
  )
  const win = installers(
    packages([
      {
        ...release,
        assets: [
          { ...asset, name: '3yiddish-app-windows-x86_64.zip' },
          { ...asset, name: '3yiddish-app-windows-aarch64.zip' },
        ],
      },
    ]),
  )
  assert.match(win['install-app.ps1'], /windows-x86_64\.zip' = @/)
  assert.match(win['install-app.ps1'], /windows-aarch64\.zip' = @/)
  assert.equal(win['install-app.sh'], undefined)
  const mac = installers(
    packages([
      {
        ...release,
        assets: [
          { ...asset, name: '3yiddish-app-macos-aarch64.zip' },
          { ...asset, name: '3yiddish-app-macos-x86_64.zip' },
        ],
      },
    ]),
  )
  assert.match(mac['install-app.sh'], /macos-aarch64\.zip\) tag=v1\.10\.0;/)
  assert.match(mac['install-app.sh'], /macos-x86_64\.zip\) tag=v1\.10\.0;/)
  assert.equal(mac['install-app.ps1'], undefined)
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

test(
  'piped installer verifies, extracts and clears quarantine for macOS zip',
  { skip: process.platform === 'win32' },
  () => {
    const dir = mkdtempSync(join(tmpdir(), '3y-mac-install-'))
    try {
      const macRelease = {
        ...release,
        assets: [{ ...asset, name: '3yiddish-app-macos-aarch64.zip' }],
      }
      const script = installers(packages([macRelease]))['install-app.sh']
      const env = {
        ...process.env,
        HOME: dir,
        PATH: dir + ':' + process.env.PATH,
      }
      writeFileSync(
        join(dir, 'uname'),
        '#!/bin/sh\ncase "$1" in -s) echo Darwin;; *) echo arm64;; esac\n',
        { mode: 0o700 },
      )
      writeFileSync(
        join(dir, 'curl'),
        '#!/bin/sh\nwhile [ "$1" != -o ]; do shift; done\nprintf %s "$PAYLOAD" > "$2"\n',
        { mode: 0o700 },
      )
      writeFileSync(
        join(dir, 'ditto'),
        '#!/bin/sh\nmkdir -p "$4/3Yiddish.app/Contents"\ncp "$3" "$4/3Yiddish.app/Contents/marker"\n',
        { mode: 0o700 },
      )
      writeFileSync(
        join(dir, 'xattr'),
        '#!/bin/sh\nprintf "%s\\n" "$*" >> "$HOME/xattr.log"\n',
        { mode: 0o700 },
      )
      execFileSync('sh', [], {
        input: script,
        env: { ...env, PAYLOAD: 'good' },
      })
      assert.equal(
        readFileSync(join(dir, 'Applications/3Yiddish.app/Contents/marker'), 'utf8'),
        'good',
      )
      assert.match(
        readFileSync(join(dir, 'xattr.log'), 'utf8'),
        /-dr com\.apple\.quarantine .*Applications\/3Yiddish\.app/,
      )
      for (const payload of ['evil', 'short']) {
        assert.notEqual(
          spawnSync('sh', [], {
            input: script,
            env: { ...env, PAYLOAD: payload },
          }).status,
          0,
        )
        assert.equal(
          readFileSync(join(dir, 'Applications/3Yiddish.app/Contents/marker'), 'utf8'),
          'good',
        )
      }
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  },
)

test('Android exposes only stable universal and per-ABI APKs, without desktop scripts', () => {
  const universal = '3yiddish-app-android.apk'
  const arm64 = '3yiddish-app-android-arm64-v8a.apk'
  const x64 = '3yiddish-app-android-x86_64.apk'
  const files = packages([
    { ...release, assets: [universal, arm64, x64, '3yiddish-app-android-armeabi-v7a.apk', 'unsigned.apk', '3Yiddish-debug.apk', 'rehearsal-only.apk']
      .map(name => ({ ...asset, name })) },
    { ...release, tag_name: 'v1.11.0', prerelease: true, assets: [{ ...asset, name: universal }] },
  ])
  const hash = asset.digest.slice(7)
  assert.deepEqual(files, [
    { name: universal, tag: release.tag_name, os: 'android', arch: 'universal', size: asset.size, hash },
    { name: arm64, tag: release.tag_name, os: 'android', arch: 'arm64-v8a', size: asset.size, hash },
    { name: x64, tag: release.tag_name, os: 'android', arch: 'x86_64', size: asset.size, hash },
  ])
  assert.deepEqual(installers(files), {})
})
