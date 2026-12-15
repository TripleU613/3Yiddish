<script setup lang="ts">
import Night from './Night.vue'
import Legal from './Legal.vue'
import { computed, ref, watch } from 'vue'
import {
  parseBoard,
  parseBench,
  byCategory,
  sortedRuns,
  type Period,
  type Category,
  type Column,
  type Board,
  type Bench,
} from './rankings'

declare const __THREE__: string
declare const __WORD__: string
const logo = [__THREE__, __WORD__]
const route = location.pathname.replace(/\/$/, '')
const legal = route === '/privacy' ? 'privacy' : route === '/terms' ? 'terms' : null
const benchmark = route === '/benchmark'
const heading = benchmark ? 'Model accuracy' : 'Community rankings'
if (!legal) document.title = heading + ' · 3Yiddish'
const periods = ['week', 'month', 'all'] as const
const period = ref<Period>('all')
const category = ref<Category>('points')
const columns = computed(() => ({
  model_name: 'Model',
  ww100: 'WW/100 v2',
  ci95: '95% CI',
  conversational: 'Conversation',
  lk: 'Hebrew terms',
  fast_yinglish: 'Fast Yinglish',
  silence_fp: 'Silence FP',
  hosted_or_local: 'Service',
  clips_count: 'Clips',
  speakers_count: 'Speakers',
}))
const compact = matchMedia('(max-width: 640px)')
const phone = ref(compact.matches)
compact.addEventListener('change', (event) => {
  phone.value = event.matches
})
const metric = ref<Column>('ww100')
const visibleKeys = computed<Column[]>(() =>
  phone.value
    ? ['model_name', metric.value]
    : (Object.keys(columns.value) as Column[]),
)
const sort = ref<Column>('ww100')
watch(metric, (key) => {
  sort.value = key
  descending.value = false
})
watch(phone, (narrow) => {
  if (narrow && sort.value !== 'model_name') metric.value = sort.value
})
const descending = ref(false)
function order(key: Column) {
  descending.value = key === sort.value && !descending.value
  sort.value = key
}
const service = ref('all')
const data = ref<Board>()
const bench = ref<Bench>()
const status = ref<'pending' | 'ready' | 'closed' | 'error'>('pending')
const retry = ref(0)
watch(
  [period, retry],
  async ([window], _, cleanup) => {
    if (legal) return
    const controller = new AbortController()
    cleanup(() => controller.abort())
    status.value = 'pending'
    data.value = undefined
    bench.value = undefined
    try {
      const path = benchmark ? 'benchmark' : 'contributors?window=' + window
      const res = await fetch('/api/v1/rankings/' + path, {
        signal: AbortSignal.any([
          controller.signal,
          AbortSignal.timeout(12000),
        ]),
        headers: { Accept: 'application/json' },
        credentials: 'omit',
        redirect: 'error',
        cache: 'no-store',
      })
      if (controller.signal.aborted) return
      if ([401, 403, 404].includes(res.status)) {
        status.value = 'closed'
        return
      }
      if (!res.ok) throw Error()
      const raw: unknown = await res.json()
      if (controller.signal.aborted) return
      if (benchmark) bench.value = parseBench(raw)
      else data.value = parseBoard(raw, window)
      status.value = 'ready'
    } catch {
      if (!controller.signal.aborted) status.value = 'error'
    }
  },
  { immediate: true },
)
const people = computed(() =>
  data.value ? byCategory(data.value, category.value) : [],
)
const runs = computed(() =>
  sortedRuns(
    (bench.value?.runs ?? []).filter(
      (r) =>
        service.value === 'all' ||
        r.hosted_or_local.toLowerCase() === service.value,
    ),
    sort.value,
    descending.value,
  ),
)
const number = (n: number) =>
  n.toLocaleString('en-US', { maximumFractionDigits: 2 })
const bars = Array.from({ length: 37 }, (_, i) => {
  const weight = Math.cos(((i - 18) * Math.PI) / 38) ** 2
  return {
    height: 8 + weight * (28 + 40 * Math.abs(Math.cos(i * 1.7))) + '%',
    opacity: 0.35 + 0.65 * weight,
    animationDelay: -i * 0.23 + 's',
  }
})
</script>

<template>
  <Legal v-if="legal" :page="legal" />
  <template v-else>
    <div class="board-sky" aria-hidden="true"><Night /></div>
  <header>
    <a class="brand" href="/" aria-label="3Yiddish" dir="ltr">
      <i
        v-for="src in logo"
        :key="src"
        :style="{ maskImage: 'url(' + src + ')' }"
      ></i>
    </a>
    <nav>
      <a href="/rankings" :aria-current="!benchmark ? 'page' : undefined"
        >Contributors</a
      >
      <a href="/benchmark" :aria-current="benchmark ? 'page' : undefined"
        >Benchmark</a
      >
    </nav>
    <a class="home-link" href="/#download">Get started ↗</a>
  </header>
  <main>
    <section class="intro">
      <div>
        <h1>{{ heading }}</h1>
        <p>
          {{
            benchmark
              ? 'Wrong words per 100 words. Lower is better.'
              : 'Recognizing the people who correct clips and contribute Yiddish recordings.'
          }}
        </p>
      </div>
      <div class="signal" aria-hidden="true">
        <i v-for="(style, i) in bars" :key="i" :style="style"></i>
      </div>
    </section>
    <div class="filters">
      <template v-if="!benchmark">
        <div class="group">
          <button
            v-for="(p, i) in periods"
            :key="p"
            :aria-pressed="period === p"
            @click="period = p"
          >
            {{ ['7 days', '30 days', 'All time'][i] }}
          </button>
        </div>
        <select v-model="category" aria-label="Category">
          <option value="points">Overall</option>
          <option value="accepted_clips_count">Clip corrections</option>
          <option value="approved_zip_minutes">Data archives</option>
        </select>
      </template>
      <div v-else class="group">
        <button
          v-for="(s, i) in ['all', 'hosted', 'local']"
          :key="s"
          :aria-pressed="service === s"
          @click="service = s"
        >
          {{ ['All', 'Hosted', 'Local'][i] }}
        </button>
      </div>
      <select v-if="benchmark && phone" v-model="metric" aria-label="Metric">
        <option
          v-for="(label, key) in columns"
          :key="key"
          :value="key"
          :disabled="key === 'model_name'"
        >
          {{ label }}
        </option>
      </select>
    </div>
    <section class="panel" aria-live="polite" :aria-busy="status === 'pending'">
      <div
        v-if="status !== 'ready' || !(benchmark ? runs : people).length"
        class="empty"
      >
        <template v-if="status === 'pending'">Loading…</template>
        <template v-else-if="status === 'closed'">
          <svg
            width="30"
            height="30"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="1.7"
          >
            <rect x="4" y="10" width="16" height="11" rx="3" />
            <path d="M7 10V7a5 5 0 0 1 10 0v3M12 14v3" />
          </svg>
          <strong>Private preview</strong>
          These results are not public yet.
        </template>
        <template v-else-if="status === 'error'"
          >Could not load results.
          <button @click="retry++">Try again</button></template
        >
        <template v-else>No qualifying results for this selection.</template>
      </div>
      <div
        v-else-if="benchmark"
        class="scroll"
        tabindex="0"
        :aria-label="heading"
      >
        <table>
          <thead>
            <tr>
              <th
                v-for="key in visibleKeys"
                :key="key"
                :aria-sort="
                  sort === key
                    ? descending
                      ? 'descending'
                      : 'ascending'
                    : 'none'
                "
              >
                <button @click="order(key)">
                  {{ columns[key] }}
                  {{ sort === key ? (descending ? '↓' : '↑') : '↕' }}
                </button>
              </th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="run in runs" :key="run.id">
              <td v-for="key in visibleKeys" :key="key">
                <bdi>{{
                  run[key] === null
                    ? '—'
                    : typeof run[key] === 'number'
                      ? number(run[key])
                      : run[key]
                }}</bdi>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
      <template v-else>
        <div class="row labels">
          <span>#</span><span>Contributor</span><span>Clips</span
          ><span>Minutes</span><span>Points</span>
        </div>
        <div class="row" v-for="(person, i) in people" :key="person.rank">
          <span>{{ category === 'points' ? person.rank : i + 1 }}</span>
          <div>
            <bdi>{{ person.display_name }}</bdi><small>{{
              person.tier_badge
            }}</small>
          </div>
          <span :class="{ active: category === 'accepted_clips_count' }">{{
            number(person.accepted_clips_count)
          }}</span>
          <span :class="{ active: category === 'approved_zip_minutes' }">{{
            number(person.approved_zip_minutes)
          }}</span>
          <span :class="{ active: category === 'points' }">{{
            number(person.points)
          }}</span>
        </div>
      </template>
    </section>
    <aside v-if="benchmark">
      <strong>How to read the results</strong>
      <p>
        WW/100 v2 counts wrong words per hundred. The 95% confidence interval
        shows uncertainty. Runs need at least 150 sealed clips and 20 speakers.
        A dash means no measurement.
      </p>
    </aside>
    <p v-else class="note">
      Only contributors who opt in appear here. Categories compare the top 100
      by overall points.
    </p>
  </main>
  </template>
</template>
