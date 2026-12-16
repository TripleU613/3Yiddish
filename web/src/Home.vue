<script setup lang="ts">
import Example from './Example.vue'
import InkBook from './InkBook.vue'
import Signature from './Signature.vue'
import { onMounted, ref } from 'vue'
import Night from './Night.vue'
import Legal from './Legal.vue'
declare const __THREE__: string
declare const __WORD__: string
type AppRelease = {
  name: string
  os: string
  arch: string
  tag: string
  hash: string
  size: number
}
declare const __APP_RELEASES__: AppRelease[]
const files = ref<AppRelease[]>([...__APP_RELEASES__])
const banner = ref('')
const privateMode = ref(true)
const logo = [__THREE__, __WORD__]
const route = location.pathname.replace(/\/$/, '')
const legal = route === '/privacy' ? 'privacy' : route === '/terms' ? 'terms' : null
if (!legal) document.title = 'Yiddish, in writing · 3Yiddish'
const modes = [
  {
    label: 'Transcribe',
    body: 'Record a voice note or open a lecture. Tap a timed word to hear it again, then correct it right in the transcript.',
    line: 'The story begins by the lake.',
  },
  {
    label: 'Translate',
    body: 'Turn spoken Yiddish into English, or translate written messages in either direction.',
    line: 'We stayed until the stars came out.',
  },
  {
    label: 'Live Reader',
    body: 'Follow a conversation in large, moving captions. Scroll back to catch a phrase you missed. Choose Hosted or a compatible local engine.',
    line: 'Look up at the sky.',
  },
]
const questions = [
  {
    title: 'Do I need a powerful computer?',
    answer:
      'No. Choose Hosted to process recordings on our servers. Sign in with your JTech Forums account to use your credits.',
  },
  {
    title: 'Can I transcribe offline?',
    answer:
      'Yes. Download a compatible model inside the app, then select Local before recording.',
  },
  {
    title: 'Where does my audio go?',
    answer:
      'Hosted sends your recording to the service for processing. Hosted Live streams audio as you speak. With an on-device engine selected, transcription runs on your device.',
  },
  {
    title: 'How can I earn credits?',
    answer:
      'Open Contribute in your account menu to correct a 30-second transcript, upload a ZIP of recordings, or share a public media link for review. You can check submission status and reviewer replies directly in your in-app Notifications inbox. Share only material you have permission to provide.',
  },
]
const mode = ref(0)
const osNames: Record<string, string> = {
  windows: 'Windows',
  macos: 'macOS',
  linux: 'Linux',
  android: 'Android',
}
const osOrder = ['windows', 'macos', 'linux', 'android']
function availableOses(list: AppRelease[]) {
  return osOrder.filter((os) => list.some((f) => f.os === os))
}
const selected = ref(availableOses(files.value)[0] ?? 'linux')
const cli = ref(false)
const copied = ref('')
onMounted(async () => {
  try {
    const resp = await fetch('/api/v1/status', { cache: 'no-store' })
    if (!resp.ok) return
    const data = (await resp.json()) as {
      private_mode?: unknown
      hosted_paused?: unknown
      site_status_banner?: unknown
      maintenance_message?: unknown
      app_releases?: unknown
    }
    if (typeof data.private_mode === 'boolean') privateMode.value = data.private_mode
    const custom = typeof data.site_status_banner === 'string' ? data.site_status_banner.trim() : ''
    const maint =
      data.hosted_paused === true && typeof data.maintenance_message === 'string'
        ? data.maintenance_message.trim()
        : ''
    banner.value = custom || maint
    if (Array.isArray(data.app_releases) && data.app_releases.length > 0) {
      const valid = data.app_releases.filter(
        (r): r is AppRelease =>
          Boolean(r) &&
          typeof r === 'object' &&
          typeof (r as AppRelease).name === 'string' &&
          /^v\d+\.\d+\.\d+$/.test(String((r as AppRelease).tag ?? '')) &&
          /^(linux|windows|macos|android)$/.test(String((r as AppRelease).os ?? '')) &&
          typeof (r as AppRelease).arch === 'string' &&
          Number.isSafeInteger((r as AppRelease).size) &&
          (r as AppRelease).size > 0 &&
          /^[a-f0-9]{64}$/.test(String((r as AppRelease).hash ?? '')),
      )
      if (valid.length > 0) {
        files.value = valid
        selected.value = availableOses(valid)[0] ?? valid[0].os
      }
    }
  } catch {
    // Keep build-time release metadata when previewed statically
  }
})
async function copy(text: string) {
  try {
    await navigator.clipboard.writeText(text)
    copied.value = text
  } catch {
    copied.value = 'error'
  }
}
function command(windows: boolean) {
  const path = cli.value
    ? 'https://github.com/TripleU613/3Yiddish/releases/latest/download/install'
    : 'https://3yiddish.tripleu.org/install-app'
  return windows
    ? 'irm ' + path + '.ps1 | iex'
    : 'curl -fsSL ' + path + '.sh | sh'
}
</script>

<template>
  <Legal v-if="legal" :page="legal" />
  <div v-else class="home">
    <section class="hero" id="top">
      <div v-if="banner" class="status-banner" role="status">{{ banner }}</div>
      <Night />
      <div class="moon" aria-hidden="true"></div>
      <header>
        <a href="/" class="brand" aria-label="3Yiddish" dir="ltr"
          ><i
            v-for="src in logo"
            :key="src"
            :style="{ maskImage: 'url(' + src + ')' }"
          ></i
        ></a>
        <nav>
          <a href="/rankings">Contributors</a>
          <a href="/benchmark">Benchmark</a>
        </nav>
        <a class="terminal" href="#download" @click="cli = true"
          ><svg
            width="23"
            height="20"
            viewBox="0 0 23 20"
            fill="none"
            stroke="currentColor"
            stroke-linecap="round"
            stroke-width="2.2"
            aria-hidden="true"
          >
            <path d="M3 4 9 10 3 16M12 16Q16 15 20 16" />
          </svg>
          Terminal</a
        >
      </header>
      <div class="pitch">
        <div class="signal" aria-hidden="true">
          <i
            v-for="n in 29"
            :key="n"
            :style="{
              '--n': n,
              height:
                4 +
                32 * Math.sin(n * 0.55) ** 2 * Math.sin(n * 0.105) ** 2 +
                'px',
            }"
          ></i>
        </div>
        <h1>
          Yiddish,
          <Signature />
        </h1>
        <p>
          Turn Yiddish voice notes, conversations and lectures into text you can
          edit, translate and share.
        </p>
        <div class="cta">
          <a class="primary" href="#download" @click="cli = false"
            >{{ files.length ? 'Get 3Yiddish' : 'Get started' }}
            <svg
              width="18"
              height="18"
              fill="none"
              stroke="currentColor"
              stroke-width="2"
              viewBox="0 0 24 24"
            >
              <path d="M12 3v17m-7-7 7 7 7-7" /></svg
          ></a>
          <a href="#preview">See how it works</a>
        </div>
      </div>
    </section>
    <main>
      <section id="preview">
        <div>
          <small>01 / The app</small>
          <h2>
            From speech
            <em
              >to text.<svg aria-hidden="true" viewBox="0 0 182 24">
                <path
                  fill="#ff96b5"
                  d="M1 18Q58 1 174 4L152 6 181 7Q72 9 6 21L18 17ZM45 22Q91 9 147 12Q101 13 45 22"
                /></svg
            ></em>
          </h2>
          <div class="switch">
            <button
              v-for="(m, i) in modes"
              :key="i"
              :aria-pressed="mode === i"
              @click="mode = i"
            >
              {{ m.label }}
            </button>
          </div>
          <p>{{ modes[mode].body }}</p>
        </div>
        <Example :key="mode" :mode="mode" :line="modes[mode].line" />
      </section>
      <section id="download">
        <div class="install-intro">
          <small>02 / Installation</small>
          <h2>
            Get
            <em
              >3Yiddish.<svg aria-hidden="true" viewBox="0 0 58 51">
                <path
                  fill="#ffa4bb"
                  d="M4 33Q11 7 16 3Q21-1 18 9Q14 20 4 33M15 39Q37 13 44 16Q48 20 15 39M23 46Q53 37 54 42Q57 46 23 46"
                /></svg
            ></em>
          </h2>
          <div class="switch">
            <button :aria-pressed="!cli" @click="cli = false">
              Desktop & Android
            </button>
            <button :aria-pressed="cli" @click="cli = true">Terminal</button>
          </div>
          <p>
            {{
              cli
                ? 'Choose your shell and copy the command to install the standalone CLI.'
                : files.length
                  ? 'Choose your platform to download the app.'
                  : 'Choose the app for a visual workspace, or use the terminal to transcribe files from the command line.'
            }}
          </p>
        </div>
        <div v-if="!cli && !files.length" class="availability">
          <div class="availability-title">
            <strong>Desktop &amp; Android</strong
            ><span>{{ privateMode ? 'Private testing' : 'Coming soon' }}</span>
          </div>
          <div class="systems">
            <div v-for="(title, os) in osNames" :key="os">
              <svg aria-hidden="true" viewBox="0 0 32 32" fill="currentColor">
                <path
                  v-if="os === 'windows'"
                  d="M3 5 14 3.6V15H3zm13-1.7L29 1.5V15H16zM3 17h11v11.4L3 27zm13 0h13v13.5l-13-1.8z"
                />
                <path
                  v-else-if="os === 'macos'"
                  d="M17 8c-.4-3.9 3-7 6.5-7C23.2 4.5 20.7 7.9 17 8Zm10.7 3.7c-5.8 3.2-4 10.5.9 12.1-1.1 3-3.8 7.3-6.5 7.2-2 0-3.2-1.3-5.6-1.3S13 31 11.1 31C7.6 31 3 23.6 3 17.3 3 11.4 6.4 8 10.8 8c2.4 0 4 1.4 5.7 1.4 2.1 0 3.4-1.5 6-1.5 2.1 0 4.2 1.2 5.2 3.8Z"
                />
                <g
                  v-else-if="os === 'linux'"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="2"
                  stroke-linejoin="round"
                >
                  <rect x="2" y="5" width="28" height="22" rx="4" />
                  <path d="m8 11 5 5-5 5m8 0h8" />
                </g>
                <g v-else>
                  <path
                    d="M1 24a15 15 0 0 1 30 0ZM7 4l5 8m13-8-5 8"
                    stroke="currentColor"
                    stroke-width="2"
                    stroke-linecap="round"
                  />
                  <circle cx="9" cy="18" r="1.6" fill="#182546" />
                  <circle cx="23" cy="18" r="1.6" fill="#182546" />
                </g>
              </svg>
              {{ title }}
            </div>
          </div>
          <div class="release-note">
            {{
              privateMode
                ? 'App downloads are still private. Select Terminal for the CLI installer.'
                : 'App packages are being finalized. Select Terminal for the CLI installer.'
            }}
          </div>
        </div>
        <div v-else class="downloads">
          <template v-if="!cli">
            <div class="platforms">
              <button
                v-for="os in availableOses(files)"
                :key="os"
                :aria-pressed="selected === os"
                @click="selected = os"
              >
                {{ osNames[os] }}
              </button>
            </div>
            <article
              v-for="file in files.filter((f) => f.os === selected)"
              :key="file.name"
            >
              <a
                :href="
                  'https://github.com/TripleU613/3Yiddish/releases/download/' +
                  file.tag +
                  '/' +
                  file.name
                "
                dir="ltr"
                >↓ {{ file.name }}</a
              >
              <span dir="ltr"
                >{{ file.tag.slice(1) }} ·
                {{ (file.size / 1048576).toFixed(1) }} MiB</span
              >
              <details>
                <summary>SHA-256</summary>
                <code dir="ltr">{{ file.hash }}</code>
              </details>
            </article>
          </template>
          <template v-for="win in [false, true]" :key="String(win)">
            <div
              v-if="
                cli ||
                (selected !== 'android' && (selected === 'windows') === win)
              "
              class="command"
            >
              <strong>{{
                win
                  ? 'Windows · PowerShell'
                  : cli
                    ? 'Linux · macOS · Termux'
                    : osNames[selected]
              }}</strong>
              <div dir="ltr">
                <code>{{ command(win) }}</code><button
                  @click="copy(command(win))"
                >
                  {{ copied === command(win) ? 'Copied' : 'Copy' }}
                </button>
              </div>
            </div>
          </template>
          <p v-if="copied === 'error'" role="status">
            Select the command to copy it manually.
          </p>
        </div>
      </section>
      <section id="questions">
        <div>
          <small>03 / Questions</small>
          <h2>Before you <em>start.</em></h2>
          <InkBook />
        </div>
        <div class="answers">
          <details v-for="item in questions" :key="item.title" name="questions">
            <summary>{{ item.title }}</summary>
            <p>{{ item.answer }}</p>
          </details>
        </div>
      </section>
    </main>
    <div class="shore">
      <Night />
      <a href="#top" aria-label="Back to top">↑</a>
    </div>
    <div class="base">
      <footer>
        <a href="/" class="brand" aria-label="3Yiddish home"
          ><i
            v-for="src in logo"
            :key="src"
            :style="{ maskImage: 'url(' + src + ')' }"
          ></i></a
        ><a href="/rankings">Contributors</a><a href="/benchmark">Benchmark</a
        ><a href="/privacy">Privacy</a><a href="/terms">Terms</a>
      </footer>
    </div>
  </div>
</template>
<style scoped>
.home {
  background:
    radial-gradient(ellipse 40% 18% at 80% 56%, #22346688, transparent),
    radial-gradient(ellipse 50% 32% at 0% 95%, #24275d80, transparent), #0c122a;
  --ink: #f6f7ff;
  --accent: #a4beff;
  color: var(--ink);
}
.status-banner {
  position: relative;
  z-index: 3;
  background: rgba(164, 190, 255, 0.14);
  border-bottom: 1px solid rgba(164, 190, 255, 0.28);
  color: #f6f7ff;
  text-align: center;
  padding: 10px 16px;
  font-size: 0.92rem;
}
.hero {
  position: relative;
  isolation: isolate;
  min-height: max(670px, 96svh);
  overflow: hidden;
  background: #101937;
}
.hero:after {
  content: '';
  position: absolute;
  inset: 89% 0 0;
  pointer-events: none;
  background: linear-gradient(transparent, #0c122a);
}
header {
  position: relative;
  border: 0;
  padding-block: 25px;
  width: min(1180px, 89%);
  z-index: 2;
}
header a,
.terminal,
.cta a {
  color: #e5ebff;
  font-size: 15px;
}
.terminal,
.cta a {
  border: 1px solid #b7cfff44;
  background: #141e3b80;
  border-radius: 12px;
}
.terminal {
  gap: 10px;
  padding: 0 16px;
}
.terminal,
.cta a {
  transition:
    transform 0.2s,
    box-shadow 0.2s;
}
.cta .primary:hover,
.terminal:hover {
  transform: translateY(-2px);
  box-shadow: 0 4px 32px #8baaff55;
}
#download {
  position: relative;
  background: radial-gradient(
    ellipse 38% 60% at 88% 52%,
    #37477733,
    transparent
  );
}
small:before {
  content: '✦';
  color: #fa8fab;
  margin-right: 10px;
}
@media (prefers-reduced-motion: reduce) {
  .terminal,
  .cta a {
    transition: none;
  }
}
.terminal:focus-visible {
  outline: 2px solid var(--accent);
}
a:hover,
button:hover {
  color: white;
  background-color: #ffffff15;
}
.brand:hover,
nav a:hover {
  background: transparent;
}
.moon {
  position: absolute;
  width: clamp(44px, 6vw, 96px);
  aspect-ratio: 1;
  top: 19%;
  right: 12%;
  background: #bcd3ff;
  mask: url('../../apps/ui/icons/crescent.svg') center/contain no-repeat;
  transform: rotate(-15deg);
}
.pitch {
  position: relative;
  text-align: center;
  margin: clamp(42px, 10svh, 160px) auto 0;
  width: 92%;
  padding-bottom: 32svh;
}
.signal {
  margin: auto;
  width: 100%;
  height: 40px;
  justify-content: center;
  gap: 4px;
}
.signal i {
  width: 4px;
  background: var(--red);
  border-radius: 2px;
  animation: voice 2.2s ease-in-out infinite alternate;
  animation-delay: calc(-0.19s * var(--n));
}
@keyframes voice {
  to {
    transform: scaleY(0.45);
  }
}
h1,
h2 {
  letter-spacing: -0.065em;
  line-height: 1.06;
  margin: 20px 0 0;
  font-weight: 720;
}
h1 {
  font-size: clamp(56px, 7.4vw, 116px);
  text-shadow: 0 4px 30px #0c143580;
}
h2 em {
  font-family: Georgia, 'Liberation Serif', serif;
  font-weight: 400;
  font-style: italic;
  font-size: 1.12em;
  letter-spacing: -0.065em;
  color: #b6d0ff;
  background: linear-gradient(115deg, #e8eeff 5%, #a0c1ff 48%, #e5bfff);
  background-clip: text;
  -webkit-text-fill-color: transparent;
  padding-right: 0.08em;
  text-shadow: none;
}
p {
  max-width: 56ch;
  color: #c1cdee;
  font-size: 18px;
  line-height: 1.6;
}
.pitch p {
  max-width: 535px;
  margin: clamp(26px, 2.4vw, 42px) auto 32px;
  font-size: clamp(18px, 1.5vw, 22px);
  text-wrap: balance;
  color: #dae4ff;
}
.cta,
.switch,
.platforms,
footer,
.command div {
  display: flex;
  align-items: center;
  gap: 12px;
  flex-wrap: wrap;
}
.cta {
  justify-content: center;
}
.cta a {
  padding: 0 24px;
  min-height: 54px;
  font-weight: 650;
  gap: 14px;
}
.cta .primary {
  background: #b1caff;
  color: #0a1431;
  border-color: #bdd4ff;
  box-shadow: 0 6px 26px #0d184738;
}
.cta .primary:hover {
  background: #dceaff;
}
main {
  width: min(1100px, 88%);
}
main section {
  padding: 92px 0;
  border-bottom: 1px solid #bcd4ff27;
}
#preview {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 6%;
  align-items: center;
}
small {
  font: 600 13px monospace;
  text-transform: uppercase;
  letter-spacing: 0.09em;
  color: var(--accent);
}
h2 {
  font-size: clamp(37px, 4vw, 60px);
  margin-bottom: 32px;
}
.switch,
.platforms {
  gap: 5px;
  margin-block: 22px;
}
button {
  border-radius: 11px;
  font-size: 15px;
  cursor: pointer;
  background: #1b2748;
  color: #cfdbff;
}
button[aria-pressed='true'] {
  background: #abc6ff;
  color: #101a36;
}

.command div {
  background: #121d39;
  border: 1px solid #334267;
  border-radius: 15px;
  padding: 10px 12px 10px 18px;
  margin-top: 8px;
  justify-content: space-between;
}
code {
  overflow-wrap: anywhere;
  font-size: 14px;
}
article {
  padding-block: 14px;
}
article a {
  color: var(--accent);
  margin-inline-end: 24px;
  overflow-wrap: anywhere;
}
summary {
  cursor: pointer;
}
footer {
  padding: 28px 0;
  gap: 20px;
}
footer .brand {
  transform: scale(0.78);
  transform-origin: left;
}
@media (max-width: 510px) {
  footer {
    gap: 12px;
    font-size: 14px;
  }
  footer .brand {
    width: 96px;
    transform: none;
  }
  footer .brand i {
    height: 14px;
    width: 10px;
  }
  footer .brand i + i {
    width: 74px;
  }
}
@media (max-width: 365px) {
  .terminal {
    padding: 0 10px;
    font-size: 14px;
  }
  .cta a {
    min-height: 48px;
  }
}
@media (max-width: 800px) {
  .signal {
    gap: 2px;
  }
  .moon {
    top: 12%;
    right: 7%;
  }
  .pitch {
    margin-top: 52px;
    padding-bottom: 260px;
  }
  .hero {
    min-height: 94svh;
  }
  .pitch p {
    max-width: 420px;
  }
  .cta a {
    padding: 0 15px;
  }
  header {
    display: flex;
    justify-content: space-between;
    gap: 12px;
    padding-block: 16px;
  }
  nav {
    display: none;
  }
  main section {
    padding-block: 56px;
  }
}
@media (max-width: 400px) {
  .cta {
    gap: 7px;
  }
  .cta a {
    padding: 0 11px;
    font-size: 14px;
  }
  h1 {
    font-size: 48px;
  }
}
@media (prefers-reduced-motion: reduce) {
  .signal i {
    animation: none;
  }
}
#download,
#questions {
  display: grid;
  grid-template-columns: 0.87fr 1.13fr;
  gap: 7%;
  align-items: start;
}
#download {
  align-items: center;
}
#download > *,
#questions > * {
  min-width: 0;
}
.install-intro p {
  max-width: 38ch;
}
.switch {
  width: fit-content;
  background: #080f25aa;
  padding: 5px;
  border: 1px solid #9fb9ff2b;
  border-radius: 16px;
  gap: 2px;
}
.switch button {
  background: transparent;
  padding-inline: 15px;
  transition:
    background 0.2s,
    color 0.2s;
}
.switch button:hover {
  background: #29385a;
}
.switch button[aria-pressed='true'] {
  background: #a9c5ff;
  color: #0d1730;
  box-shadow: inset 0 1px #ffffff75;
}
.availability,
.downloads {
  border-radius: 24px;
  padding: clamp(20px, 2.6vw, 34px);
  background:
    radial-gradient(ellipse at 20% -15%, #40589255, transparent 75%),
    linear-gradient(135deg, #152241, #0e1831);
  border: 1px solid #99b7ff44;
  box-shadow:
    0 22px 60px #05091966,
    inset 0 1px #eef4ff14;
}
.availability-title,
.systems > div,
.answers summary {
  display: flex;
  align-items: center;
}
.availability-title,
.answers summary {
  justify-content: space-between;
  gap: 12px;
}
.availability-title {
  flex-wrap: wrap;
}
.availability-title strong {
  font-size: 18px;
  letter-spacing: -0.02em;
}
.availability-title span {
  color: #ffc1d1;
  font-size: 13px;
}
.availability-title span:before {
  content: '';
  display: inline-block;
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: #ff8eac;
  margin: 0 8px 2px 0;
  box-shadow: 0 0 12px #fc87aa;
}
.systems {
  display: grid;
  grid-template-columns: repeat(4, 1fr);
  margin: 32px 0;
}
.systems > div {
  flex-direction: column;
  gap: 12px;
  color: #cbd9fa;
  font-size: 14px;
}
.systems > div + div {
  border-left: 1px solid #a5bdf825;
}
.systems svg {
  width: 30px;
  height: 30px;
  color: #adcbff;
}
.release-note {
  font-size: 14px;
  color: #b1c0e2;
  border-top: 1px solid #aec7ff24;
  padding-top: 18px;
  text-wrap: pretty;
}
.command {
  margin: 0;
}
.command + .command {
  margin-top: 24px;
}
.command div {
  flex-wrap: nowrap;
  background: #080e22;
}
.command code {
  min-width: 0;
  color: #d0e2ff;
  line-height: 1.65;
}
.command button {
  padding: 0 12px;
}
#questions {
  border: 0;
  padding-bottom: 0;
}
.answers summary {
  list-style: none;
  font-size: clamp(17px, 1.5vw, 20px);
  font-weight: 550;
  padding: 22px 0;
  letter-spacing: -0.02em;
}
.answers summary::-webkit-details-marker {
  display: none;
}
.answers summary:after {
  content: '+';
  font: 300 26px/1 system-ui;
  color: var(--accent);
}
.answers details[open] summary:after {
  content: '−';
}
.answers details {
  border-bottom: 1px solid #accaff32;
}
.answers summary:hover,
.answers details[open] summary {
  color: #b7d1ff;
}
.answers p {
  font-size: 16px;
  margin: 0 22px 24px 0;
}
.shore {
  isolation: isolate;
  position: relative;
  height: clamp(260px, 28vw, 440px);
  display: grid;
  place-items: center;
}
.shore :deep(.scene) {
  mask-image: linear-gradient(transparent, #000 56%, #000 92%, transparent);
  transform: scaleX(-1);
}
.shore a {
  width: 46px;
  height: 46px;
  border: 1px solid #abceff66;
  border-radius: 50%;
  background: #101d40bf;
  font-size: 22px;
  color: #dae8ff;
  transition: transform 0.25s;
}
.shore a:hover {
  transform: translateY(-4px);
}
.base {
  background: #0c122a;
}
footer {
  width: min(1100px, 88%);
  margin: auto;
}
@media (max-width: 960px) {
  #preview,
  #download,
  #questions {
    grid-template-columns: minmax(0, 1fr);
    gap: 28px;
  }
  main {
    max-width: 680px;
  }
  main section {
    padding-block: 58px;
  }
  .install-intro p {
    max-width: none;
  }
  #questions h2 {
    margin-bottom: 0;
  }
}
@media (max-width: 540px) {
  .switch {
    width: 100%;
    flex-wrap: nowrap;
  }
  .switch button {
    flex: 1 0 auto;
    padding: 0 6px;
    font-size: 14px;
  }
  .systems {
    margin: 26px -10px;
  }
  .systems > div {
    font-size: 12px;
  }
  .systems svg {
    width: 24px;
    height: 24px;
  }
  .availability-title strong {
    font-size: 15px;
  }
  .availability-title span {
    font-size: 12px;
  }
  .command div {
    flex-wrap: wrap;
  }
  .command button {
    width: 100%;
  }
  .command code {
    font-size: 13px;
  }
  footer {
    justify-content: center;
    gap: 14px;
  }
  footer .brand {
    margin: 0;
  }
}
@media (max-width: 370px) {
  .switch button {
    font-size: 13px;
    padding: 0 3px;
  }
  .systems > div {
    font-size: 11px;
  }
}
@media (prefers-reduced-motion: reduce) {
  .switch button,
  .shore a {
    transition: none;
  }
}
h2 em {
  position: relative;
  white-space: nowrap;
  display: inline-block;
}
h2 em svg {
  position: absolute;
  pointer-events: none;
}
#preview h2 svg {
  left: -3%;
  width: 108%;
  top: 88%;
}
#download h2 svg {
  width: 0.72em;
  left: 99%;
  top: -0.19em;
  transform: rotate(5deg);
}
header nav a {
  position: relative;
}
header nav a::after {
  content: '';
  position: absolute;
  bottom: 1px;
  left: 0;
  width: 100%;
  height: 5px;
  background: #ff9cb9;
  mask: url('./brush.svg') center/100% 100%;
  transform: rotate(-3deg) scaleX(0);
  transform-origin: left;
}
header nav a:is(:hover, :focus-visible)::after {
  transform: rotate(-3deg) scaleX(1);
}
header .terminal {
  position: relative;
  isolation: isolate;
  border: 0;
  background: none;
  box-shadow: none;
  font-weight: 720;
  padding: 0 23px;
  color: #0c1934;
  gap: 8px;
}
header .terminal::before {
  content: '';
  position: absolute;
  inset: -1px -4px;
  z-index: -1;
  background: linear-gradient(105deg, #94bdff, #d7deff 80%, #edccff);
  mask: url('./brush.svg') center/100% 100% no-repeat;
  transform: rotate(-1deg);
}
header .terminal:hover::before {
  background: #f2daee;
  transform: rotate(1deg);
}
@media (prefers-reduced-motion: no-preference) {
  header .terminal::before,
  header nav a::after {
    transition: transform 0.24s ease-out;
  }
}
@media (max-width: 400px) {
  header .terminal {
    padding: 0 15px;
  }
}
</style>
