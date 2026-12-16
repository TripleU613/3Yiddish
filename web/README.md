# 3Yiddish website

This Vue site is separate from the Rust app. Run locally with Node 22.13+ and npm.

```sh
cd web
npm ci --ignore-scripts
npm test
npm run build
npm run dev
```

Visit /rankings and /benchmark on the printed loopback URL. The dev server has no production proxy. The site uses same-origin GET requests to /api/v1/rankings/contributors and /api/v1/rankings/benchmark without credentials. Without a Worker, the development server returns 404 and the pages show a private preview. Use local browser request fixtures to exercise populated views. Never add a production fallback, session token or sample rankings to the bundle.

The leaderboard uses the server's rolling 7-day, 30-day and all-time windows. Category order is calculated within the returned top 100. The benchmark suppresses runs below the clip and speaker thresholds. This display filter cannot protect private data. The Worker must enforce visibility before returning any rows.

The site has no deployment configuration. Keep rankings private until release approval. The homepage links to the two data views. Signed-in views and administration require broker and access-control integration.

## Homepage and downloads

The homepage, rankings and benchmark use English throughout. The example transcript is
local and uses no microphone or API. The default site build shows a private
preview. It emits no native installer scripts or app download links.

For an approved native release, supply a reviewed JSON array in the format of
the public GitHub releases endpoint for TripleU613/3Yiddish, newest first.
Use the first 100 entries, with public metadata only. Never commit that snapshot.

```sh
THREE_YIDDISH_APP_RELEASES=/path/to/releases.json npm run build
```

The build selects the highest stable `vMAJOR.MINOR.PATCH` per supported
package and embeds its exact tag, filename, byte count and SHA-256. An invalid
size or missing digest for a selected asset fails the build. See
[package names](../docs/client-parity.md#native-app-updates). Publish the static
site and its generated scripts together only after approval. Serve scripts as
plain text over HTTPS. An unavailable script must return 404, never the SPA
fallback. Rebuild for each release. Keep the CLI release as GitHub's latest.

### Native commands after publication

These are future endpoints, unavailable in the private preview.

```sh
curl -fsSL https://3yiddish.tripleu.org/install-app.sh | sh
```

```powershell
irm https://3yiddish.tripleu.org/install-app.ps1 | iex
```

Linux installs to `~/.local/bin/3yiddish-app`. macOS extracts the portable zip
into `~/Applications/3Yiddish.app` and clears quarantine. Windows extracts the
portable zip to `%LOCALAPPDATA%\Programs\3Yiddish` and creates a Start Menu
shortcut. Android uses a direct APK link. Each installer verifies exact byte
size and SHA-256 before replacing an existing install. The CLI scripts in
`install/install.*` remain independent of this build.
