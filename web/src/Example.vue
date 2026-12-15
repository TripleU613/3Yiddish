<script setup lang="ts">
import { computed, onUnmounted, ref } from 'vue'
import Night from './Night.vue'

const props = defineProps<{ mode: number; line: string }>()
const words = computed(() => props.line.split(' '))
const cursor = ref(0)
const selected = computed(() =>
  Math.min(
    words.value.length - 1,
    Math.floor((cursor.value * words.value.length) / 100),
  ),
)
const playing = ref(false)
let timer: number | undefined
function pause() {
  window.clearInterval(timer)
  playing.value = false
}
function selectWord(index: number) {
  pause()
  cursor.value = Math.ceil((100 * index) / words.value.length)
}
function togglePreview() {
  if (playing.value) return pause()
  if (cursor.value >= 100) cursor.value = 0
  playing.value = true
  timer = window.setInterval(() => {
    cursor.value = Math.min(100, cursor.value + 1)
    if (cursor.value === 100) pause()
  }, words.value.length * 6)
}
onUnmounted(pause)
</script>
<template>
  <div class="sample" :class="{ live: mode === 2 }">
    <Night v-if="mode === 2" />
    <div class="bar">
      <span class="light"></span>Text preview
      <span class="type">{{
        ['Voice note', 'English translation', 'Live Reader'][mode]
      }}</span>
    </div>
    <p class="words">
      <button
        v-for="(word, i) in words"
        :key="i"
        :class="{ current: i === selected }"
        :aria-pressed="i === selected"
        @click="selectWord(i)"
      >
        {{ word }}
      </button>
    </p>
    <div class="track">
      <button
        class="run"
        :aria-label="
          playing ? 'Pause word highlighting' : 'Animate word highlighting'
        "
        :title="playing ? 'Pause' : 'Animate words'"
        @click="togglePreview"
      >
        <svg
          aria-hidden="true"
          viewBox="0 0 24 24"
          width="21"
          height="21"
          fill="currentColor"
        >
          <path v-if="playing" d="M5 4h5v16H5zm9 0h5v16h-5z" />
          <path
            v-else
            d="M6 4.8a1 1 0 0 1 1.5-.9l12 7.2a1 1 0 0 1 0 1.8l-12 7.2a1 1 0 0 1-1.5-.9z"
          />
        </svg>
      </button>
      <label class="wave">
        <span
          v-for="n in 72"
          :key="n"
          :class="{ lit: n <= (cursor * 72) / 100 }"
          :style="{
            height:
              4 +
              Math.abs(
                Math.sin(n * 0.14) * Math.cos(n * 0.39) * Math.sin(n * 0.0436),
              ) *
                57 +
              'px',
          }"
        ></span>
        <input
          type="range"
          @input="pause"
          min="0"
          max="100"
          v-model.number="cursor"
          aria-label="Explore the sample transcript"
          :aria-valuetext="words[selected]"
        />
      </label>
    </div>
    <div class="bar caption">
      <span>Drag the waveform or tap a word</span
      ><span>{{ selected + 1 }} / {{ words.length }}</span>
    </div>
  </div>
</template>
<style scoped>
.sample {
  isolation: isolate;
  position: relative;
  overflow: hidden;
  background:
    radial-gradient(ellipse at 80% -15%, #344c8d66, transparent 65%),
    linear-gradient(140deg, #182646, #0c142d);
  border-radius: 24px;
  border: 1px solid #a0bfff50;
  box-shadow:
    0 20px 65px #05071499,
    inset 0 1px #ffffff18;
  padding: clamp(18px, 3vw, 34px);
}

.live:after {
  content: '';
  position: absolute;
  inset: 0;
  background: linear-gradient(#0a102430 0%, #09112666 50%, #070c20b0);
  z-index: -1;
}
.bar {
  display: flex;
  align-items: center;
  gap: 8px;
  color: #dae5ff;
  font-size: 13px;
}
.type,
.caption span + span {
  margin-left: auto;
  color: #aac2ff;
}
.light {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: #ff86aa;
  box-shadow: 0 0 13px #ff72ab;
}
.words {
  margin: 0;
  display: flex;
  flex-wrap: wrap;
  align-content: center;
  justify-content: center;
  min-height: 152px;
  gap: 0 4px;
}
.words button {
  isolation: isolate;
  position: relative;
  font: 500 clamp(22px, 2.15vw, 31px)/1.25 system-ui;
  letter-spacing: -0.04em;
  color: #e4eeff;
  padding: 0 4px;
  background: transparent;
  border-radius: 8px;
}
.words button:hover,
.words .current {
  color: #101a37;
}
.words .current::before,
.words button:hover::before {
  content: '';
  position: absolute;
  inset: 0 -3px;
  z-index: -1;
  background: linear-gradient(105deg, #9cbfff, #cfdaff);
  mask: url('./brush.svg') center/100% 100% no-repeat;
  transform: rotate(-2deg);
}
.live .current {
  font-weight: 700;
  transform: translateY(-4px);
  text-shadow: 0 0 16px #89b4ff;
}
.track {
  display: flex;
  align-items: center;
  gap: 16px;
}
.run {
  flex: none;
  width: 44px;
  padding: 0;
  border-radius: 50%;
  background: #a9c6ff;
  color: #0e1a35;
}
.run:hover {
  background: #d0dfff;
  color: #0d1840;
}
.wave {
  flex: 1;
  display: flex;
  position: relative;
  align-items: center;
  gap: 2px;
  height: 66px;
}
.wave span {
  flex: 1;
  background: #89aafa;
  border-radius: 3px;
}
.wave .lit {
  background: #ff90ab;
}
.wave input {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  margin: 0;
  cursor: ew-resize;
  touch-action: pan-y;
  opacity: 0;
}
.wave:focus-within {
  outline: 2px solid #a5c3ff;
  outline-offset: 4px;
  border-radius: 6px;
}
.caption {
  margin-top: 16px;
  font-size: 12px;
  color: #bacbec;
}
@media (max-width: 400px) {
  .bar {
    font-size: 11px;
  }
  .track {
    gap: 10px;
  }
  .wave {
    gap: 1px;
  }
}
</style>
