import { readFileSync } from 'node:fs'

// Build from an explicitly supplied, public release snapshot. Never ship the raw API response.
export function packages(releases) {
  if (!Array.isArray(releases)) throw Error('Expected a GitHub releases array')
  const files = new Map()
  for (const release of releases.slice(0, 100)) {
    const tag = release.tag_name
    if (
      release.draft !== false ||
      release.prerelease !== false ||
      typeof tag !== 'string' ||
      !/^v\d+\.\d+\.\d+$/.test(tag)
    )
      continue
    const version = tag.slice(1).split('.').map(Number)
    if (!version.every(Number.isSafeInteger)) continue
    for (const { name, digest, size, state } of release.assets ?? []) {
      if (state !== 'uploaded' || typeof name !== 'string') continue
      const android =
        /^3yiddish-app-android(?:-(arm64-v8a|x86_64))?\.apk$/.exec(name)
      const match =
        /^3yiddish-app-(linux|windows|macos)-(x86_64|aarch64)\.(AppImage|msi|pkg)$/.exec(
          name,
        )
      const [, os, arch, ext] = match ?? []
      if (
        !android &&
        (!match ||
          { linux: 'AppImage', windows: 'msi', macos: 'pkg' }[os] !== ext)
      )
        continue
      const old = files.get(name)
      if (old) {
        const i = version.findIndex((v, i) => v !== old.version[i])
        if (i < 0 || version[i] < old.version[i]) continue
      }
      files.set(name, {
        name,
        tag,
        version,
        os: android ? 'android' : os,
        arch: android ? (android[1] ?? 'universal') : arch,
        size,
        digest,
      })
    }
  }
  return [...files.values()].map(({ digest, version, ...file }) => {
    if (
      !Number.isSafeInteger(file.size) ||
      file.size <= 0 ||
      file.size > 512 * 1024 * 1024 ||
      typeof digest !== 'string' ||
      !/^sha256:[a-fA-F0-9]{64}$/.test(digest)
    )
      throw Error('Missing or invalid size or digest for ' + file.name)
    return { ...file, hash: digest.slice(7).toLowerCase() }
  })
}

export function installers(files) {
  const scripts = {}
  for (const ext of ['sh', 'ps1']) {
    const windows = ext === 'ps1'
    const rows = files.filter((f) =>
      windows ? f.os === 'windows' : ['linux', 'macos'].includes(f.os),
    )
    if (!rows.length) continue
    const template = readFileSync(
      new URL('../install/app.' + ext, import.meta.url),
      'utf8',
    )
    scripts['install-app.' + ext] = template.replace(
      '# RELEASE_ASSETS',
      rows
        .map(({ name, tag, size, hash }) =>
          windows
            ? `'${name}' = @{ tag='${tag}'; size=${size}; hash='${hash}' }`
            : `${name}) tag=${tag}; size=${size}; hash=${hash} ;;`,
        )
        .join('\n    '),
    )
  }
  return scripts
}
