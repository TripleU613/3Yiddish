<template>
  <svg
    class="book"
    viewBox="0 0 380 158"
    fill="none"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <defs>
      <radialGradient id="halo">
        <stop stop-color="#6996ff" stop-opacity=".23" />
        <stop offset="1" stop-color="#6097ff" stop-opacity="0" />
      </radialGradient>
      <linearGradient id="page" x2=".3" y2="1">
        <stop stop-color="#637db2" stop-opacity=".55" />
        <stop offset="1" stop-color="#203571" stop-opacity=".3" />
      </linearGradient>
    </defs>
    <ellipse cx="141" cy="94" rx="132" ry="62" fill="url(#halo)" />
    <g stroke="#97bcff" stroke-width="1.6">
      <path
        d="M28 118Q79 105 129 134Q181 109 237 120L214 86Q164 75 130 106Q96 75 53 83Z"
        fill="#101b3d"
      />
      <path
        d="M38 111Q83 103 130 131Q182 104 226 114L202 75Q157 68 130 104Q103 70 57 78Z"
        fill="url(#page)"
      />
      <path
        d="M43 106Q93 99 130 129Q166 99 218 108L197 69Q151 65 130 102Q99 68 64 72Z"
        fill="#203364"
      />
      <path d="M47 101Q95 95 130 128L130 102Q107 70 71 66Z" fill="url(#page)" />
      <path
        d="M130 128Q156 96 210 100L182 65Q152 66 130 102Z"
        fill="url(#page)"
      />
      <path
        d="M130 128Q139 96 177 81L145 55Q128 73 130 102Z"
        fill="#324881"
        stroke="#c6dbff"
      />
      <path
        d="M132 118Q137 89 166 80L142 56Q154 76 132 118"
        stroke="#89acfa"
        stroke-width=".85"
      />
      <path
        d="M43 118Q85 114 118 134M144 133Q186 116 230 122M18 132l42-4m-30 8 50-5m88 6 66-6m-29 6 46-3"
        stroke-width="1"
        opacity=".6"
      />
      <path
        d="M67 91q18-1 36 11m-32-16q19 2 39 15M76 81q12 2 20 7m65 14q12-10 35-10m-26 3q10-6 23-7"
        stroke-width="1.1"
      />
    </g>
    <path
      d="M86 116Q67 120 58 144L70 139 74 145Q76 126 99 118Z"
      fill="#fe8dae"
    />
    <path
      d="M148 51C179 10 249 84 272 44S208 36 243 61Q285 87 335 21"
      stroke="#92b8ff"
      stroke-dasharray="2 6"
    />
    <path
      d="M331 25 309 23 356 6 339 44 330 29 320 36 323 26 351 9"
      fill="#31477b"
      stroke="#bdd5ff"
      stroke-width="1.6"
    />
    <path d="M330 29 354 8 323 26 320 36Z" fill="#a0bfff" />
    <g class="glints" fill="#ff9dbb">
      <path
        d="M193 14Q194 28 205 29Q195 29 193 44Q192 30 181 29Q192 28 193 14M101 34Q102 43 109 44Q102 45 101 55Q100 45 93 44Q100 43 101 34"
      />
      <path
        fill="#bfd9ff"
        d="M286 72Q287 84 295 85Q287 85 286 97Q285 86 276 85Q285 84 286 72M58 44h3v7h-3zm-2 2h7v3h-7zm161 17h4v4h-4zm-58-49h3v3h-3zm141 20h3v3h-3zM32 81h3v3h-3zm202 1h3v3h-3z"
      />
    </g>
  </svg>
</template>
<style scoped>
.book {
  width: min(94%, 385px);
  display: block;
  margin: -16px 0 0 -14px;
}
@media (max-width: 960px) {
  .book {
    width: min(80%, 310px);
    margin: 12px auto -16px;
  }
}
@media (prefers-reduced-motion: no-preference) {
  .glints {
    animation: twinkle 3.4s ease-in-out infinite alternate;
  }
  @keyframes twinkle {
    to {
      opacity: 0.48;
      transform: translateY(-3px);
    }
  }
}
</style>
