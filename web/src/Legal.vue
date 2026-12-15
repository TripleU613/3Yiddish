<script setup lang="ts">
import { watchEffect } from 'vue'
import Night from './Night.vue'

declare const __THREE__: string
declare const __WORD__: string

const props = defineProps<{
  page: 'privacy' | 'terms'
}>()

const logo = [__THREE__, __WORD__]

const bars = Array.from({ length: 37 }, (_, i) => {
  const weight = Math.cos(((i - 18) * Math.PI) / 38) ** 2
  return {
    height: 8 + weight * (28 + 40 * Math.abs(Math.cos(i * 1.7))) + '%',
    opacity: 0.35 + 0.65 * weight,
    animationDelay: -i * 0.23 + 's',
  }
})

watchEffect(() => {
  document.title =
    (props.page === 'privacy' ? 'Privacy Policy' : 'Terms of Use') +
    ' · 3Yiddish'
})
</script>

<template>
  <div class="board-sky" aria-hidden="true"><Night /></div>
  <header>
    <a class="brand" href="/" aria-label="3Yiddish" dir="ltr">
      <i
        v-for="src in logo"
        :key="src"
        :style="{ maskImage: 'url(' + src + ')' }"
      ></i>
    </a>
    <nav aria-label="Primary">
      <a href="/rankings">Contributors</a>
      <a href="/benchmark">Benchmark</a>
      <a href="/privacy" :aria-current="page === 'privacy' ? 'page' : undefined"
        >Privacy</a
      >
      <a href="/terms" :aria-current="page === 'terms' ? 'page' : undefined"
        >Terms</a
      >
    </nav>
    <a class="home-link" href="/">← Back to home</a>
  </header>
  <main>
    <section class="intro">
      <div>
        <span class="kicker">
          {{ page === 'privacy' ? '01 / Privacy' : '02 / Terms' }}
        </span>
        <h1>{{ page === 'privacy' ? 'Privacy Policy' : 'Terms of Use' }}</h1>
        <p>
          {{
            page === 'privacy'
              ? 'How 3Yiddish handles voice recordings, transcripts, sessions, and optional community contributions.'
              : 'Licensing, community credit allowances, contribution rules, and service terms for 3Yiddish.'
          }}
        </p>
      </div>
      <div class="signal" aria-hidden="true">
        <i v-for="(style, i) in bars" :key="i" :style="style"></i>
      </div>
    </section>

    <div class="filters">
      <div class="group" role="navigation" aria-label="Legal documents">
        <a
          class="tab"
          href="/privacy"
          :aria-pressed="page === 'privacy'"
          >Privacy Policy</a
        >
        <a
          class="tab"
          href="/terms"
          :aria-pressed="page === 'terms'"
          >Terms of Use</a
        >
      </div>
      <a class="back-link" href="/">← Back to 3Yiddish home</a>
    </div>

    <article v-if="page === 'privacy'" class="panel legal-panel">
      <section class="legal-section">
        <h2>Hosted audio &amp; zero retention</h2>
        <p>
          When you transcribe or translate a recording using Hosted mode, your
          audio is processed in memory and ephemeral worker storage and deleted
          immediately after transcription completes. 3Yiddish does not keep a
          recording archive of your hosted requests.
        </p>
      </section>

      <section class="legal-section">
        <h2>Live Mode</h2>
        <p>
          Hosted Live Mode streams short audio chunks solely to return live
          captions and translations. Live Mode never writes audio to disk or R2
          object storage, and never writes live transcripts to the D1 database.
        </p>
      </section>

      <section class="legal-section">
        <h2>Private Note</h2>
        <p>
          When Private Note is enabled, 3Yiddish skips model improvement sharing,
          cashback credit rewards, and database transcript storage entirely.
        </p>
      </section>

      <section class="legal-section">
        <h2>Opt-in diagnostics &amp; model improvement sharing</h2>
        <p>
          Diagnostics and Model Improvement Sharing are strictly separate opt-in
          toggles, and both are <strong>OFF by default</strong>. Nothing is
          collected or shared unless you explicitly enable it.
        </p>
        <p>
          You can withdraw consent at any time. Using the withdrawal control in
          the app or calling
          <code dir="ltr">DELETE /api/v1/account/telemetry</code> immediately
          purges your open shared clips and stored diagnostics.
        </p>
      </section>

      <section class="legal-section">
        <h2>Identity &amp; session management</h2>
        <p>
          Authentication is handled through JTech Forums DiscourseConnect using
          your stable numeric forum ID. 3Yiddish never stores your email address
          or password. Active sessions can be inspected and revoked per device
          or globally across all devices at any time.
        </p>
      </section>

      <section class="legal-section">
        <h2>Local / on-device mode</h2>
        <p>
          When Local mode is selected with a compatible on-device engine, all
          audio capture, transcription, and translation run 100% locally on your
          machine. No audio or transcript leaves your device.
        </p>
      </section>
    </article>

    <article v-else class="panel legal-panel">
      <section class="legal-section">
        <h2>Software &amp; model licenses</h2>
        <p>
          The 3Yiddish client applications and CLI source code are licensed under
          the <strong>PolyForm Noncommercial 1.0.0</strong> license.
        </p>
        <p>
          <strong>Frontier v4</strong> model weights are governed by separate
          model weight terms and are distributed via gated, in-app download for
          eligible JTech Forums members.
        </p>
      </section>

      <section class="legal-section">
        <h2>Hosted credits &amp; fair use</h2>
        <p>
          Hosted credits are free community usage allowances earned through JTech
          Forums starter tiers and opt-in community contributions. Credits are
          not monetary currency, have no cash value, and cannot be bought, sold,
          or transferred.
        </p>
        <p>
          Hosted usage is subject to fair-use daily limits and anti-farming
          canary checks. Automated abuse or manipulation of review/contribution
          workflows may result in frozen allowances or revoked access.
        </p>
      </section>

      <section class="legal-section">
        <h2>Contributed audio &amp; archives</h2>
        <p>
          Any voice clips, transcript corrections, or ZIP archives you submit
          through Contribute must be audio that you own or have permission to
          share for open Yiddish speech research. Do not upload private,
          confidential, or third-party recordings without authorization.
        </p>
      </section>

      <section class="legal-section">
        <h2>Service terms &amp; contact</h2>
        <p>
          The 3Yiddish software and hosted service are provided
          <strong>as-is</strong>, without warranties of availability, accuracy,
          or fitness for a particular purpose.
        </p>
        <p>
          For questions, support, or account inquiries, reach us on JTech Forums
          at
          <a
            class="inline-link"
            href="https://jtechforums.org"
            target="_blank"
            rel="noopener noreferrer"
            dir="ltr"
            >jtechforums.org ↗</a
          >.
        </p>
      </section>
    </article>

    <aside class="legal-aside">
      <strong>Need help or want to manage your data?</strong>
      <p>
        Sign in to the 3Yiddish app to review device sessions, toggle telemetry,
        or withdraw shared clips. To return to downloads and documentation,
        <a class="inline-link" href="/">go back to the homepage</a>.
      </p>
    </aside>
  </main>

  <footer class="legal-footer">
    <a class="brand" href="/" aria-label="3Yiddish home" dir="ltr">
      <i
        v-for="src in logo"
        :key="src"
        :style="{ maskImage: 'url(' + src + ')' }"
      ></i>
    </a>
    <a href="/">Home</a>
    <a href="/rankings">Contributors</a>
    <a href="/benchmark">Benchmark</a>
    <a href="/privacy" :aria-current="page === 'privacy' ? 'page' : undefined"
      >Privacy</a
    >
    <a href="/terms" :aria-current="page === 'terms' ? 'page' : undefined"
      >Terms</a
    >
  </footer>
</template>

<style scoped>
.kicker {
  display: block;
  margin-bottom: 10px;
  font: 600 13px monospace;
  text-transform: uppercase;
  letter-spacing: 0.09em;
  color: var(--accent);
}
.kicker::before {
  content: '✦';
  color: var(--red);
  margin-inline-end: 10px;
}
.group .tab {
  min-height: 40px;
  padding: 0 17px;
  border-radius: 15px;
  font-size: 0.92rem;
}
.group .tab[aria-pressed='true'] {
  background: var(--accent);
  color: var(--page);
}
.back-link {
  color: var(--soft);
  font-size: 0.95rem;
}
.back-link:hover {
  color: var(--accent);
}
.legal-panel {
  padding: clamp(22px, 3.2vw, 38px);
}
.legal-section + .legal-section {
  margin-top: 26px;
  padding-top: 26px;
  border-top: 1px solid var(--line);
}
.legal-section h2 {
  margin: 0 0 10px;
  font-size: clamp(1.18rem, 2vw, 1.42rem);
  letter-spacing: -0.025em;
  line-height: 1.25;
  color: var(--ink);
}
.legal-section p {
  max-width: 70ch;
  margin: 10px 0 0;
  color: var(--soft);
}
.legal-section p:first-of-type {
  margin-top: 0;
}
.legal-section strong {
  font-size: inherit;
  color: var(--ink);
}
code {
  display: inline-block;
  padding: 2px 8px;
  border-radius: 8px;
  border: 1px solid #334267;
  background: #080e22;
  color: #d0e2ff;
  font-size: 0.88em;
  overflow-wrap: anywhere;
}
.inline-link {
  display: inline;
  min-height: 0;
  color: var(--accent);
  text-decoration: underline;
  text-underline-offset: 3px;
}
.inline-link:hover {
  color: #d5e4ff;
}
.legal-aside p {
  max-width: 70ch;
}
.legal-footer {
  position: relative;
  width: min(1040px, 88%);
  margin: 0 auto;
  padding: 28px 0 44px;
  border-top: 1px solid var(--line);
  display: flex;
  align-items: center;
  gap: 20px;
  flex-wrap: wrap;
}
.legal-footer .brand {
  transform: scale(0.78);
  transform-origin: left;
}
@media (max-width: 720px) {
  .legal-footer {
    width: calc(100% - 32px);
    gap: 14px;
    font-size: 14px;
  }
}
@media (max-width: 510px) {
  .legal-footer .brand {
    width: 96px;
    transform: none;
  }
  .legal-footer .brand i {
    height: 14px;
    width: 10px;
  }
  .legal-footer .brand i + i {
    width: 74px;
  }
}
</style>
