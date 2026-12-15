<template>
  <em class="signature">
    <span>in writing.</span>
    <svg viewBox="0 0 490 136" aria-hidden="true" focusable="false">
      <defs>
        <linearGradient
          id="ink"
          x2="490"
          y2="15%"
          gradientUnits="userSpaceOnUse"
          x1="0"
        >
          <stop stop-color="#e4edff" />
          <stop offset=".55" stop-color="#aacaFF" />
          <stop offset="1" stop-color="#ebc6ff" />
        </linearGradient>
      </defs>
      <g
        transform="rotate(-2 245 72)"
        stroke="url(#ink)"
        fill="none"
        stroke-width="3.7"
        stroke-linejoin="round"
        stroke-linecap="round"
      >
        <!-- Hairlines connect the heavier downstrokes. -->
        <path
          d="M3 78Q20 68 34 44C10 97 32 93 61 50L48 85Q88 22 91 48C90 57 69 89 87 85Q98 84 116 65"
        />
        <path
          d="M130 73Q144 63 160 42C124 113 162 88 182 46C165 103 195 92 211 53C218 33 206 36 207 49Q210 64 235 47L222 85C231 63 243 41 256 41Q246 65 275 45C245 105 282 93 309 31L316 13C278 92 291 100 338 46C312 101 342 94 370 44L354 85C380 43 406 23 390 57C374 93 386 92 413 66"
        />
        <path
          d="M448 53C452 32 425 43 411 68C394 101 435 82 452 44C436 86 414 139 393 124C379 110 434 99 472 65"
        />
        <path d="M276 43Q307 35 357 33" />
      </g>
      <g transform="rotate(-2 245 72)" fill="url(#ink)">
        <path
          d="M30 43Q35 37 39 44Q20 78 27 85Q9 87 30 43ZM57 47Q63 39 67 45L50 86Q46 91 43 85ZM86 42Q104 38 89 66Q81 82 86 85Q70 86 79 65Q91 44 86 42Z"
        />
        <path
          d="M155 43Q160 36 165 42Q146 79 151 85Q133 87 155 43ZM179 45Q184 40 187 46Q176 79 182 84Q165 85 179 45ZM231 46Q237 38 241 45L224 87Q217 90 217 84ZM270 44Q275 38 280 44Q261 80 267 84Q248 85 270 44Z"
        />
        <path
          d="M312 13Q318 5 321 12Q283 87 300 84Q275 91 312 13ZM333 46Q338 39 343 45Q324 81 330 84Q310 86 333 46ZM365 44Q370 37 375 44L357 86Q352 91 349 85ZM387 41Q407 36 392 64Q381 81 388 85Q369 87 380 63Q393 41 387 41Z"
        />
        <path
          d="M443 42C427 43 403 83 416 84C391 89 409 44 443 42ZM448 44Q453 37 457 43Q422 130 397 126Q418 124 448 44Z"
        />
        <ellipse cx="41" cy="26" rx="5" ry="6" />
        <ellipse cx="283" cy="26" rx="5" ry="6" />
        <ellipse cx="348" cy="17" rx="5" ry="6" />
        <circle cx="470" cy="82" r="5.5" />
      </g>
      <path
        class="flourish"
        d="M102 117Q207 94 378 101Q245 105 180 119"
        fill="none"
        stroke="#ffa1be"
        stroke-width="2.7"
        stroke-linecap="round"
        pathLength="1"
      />
    </svg>
  </em>
</template>
<style scoped>
.signature {
  position: relative;
  display: inline-block;
  width: 4.85em;
  height: 1.05em;
  vertical-align: bottom;
  font-size: inherit;
  padding: 0;
}
span {
  position: absolute;
  width: 1px;
  height: 1px;
  overflow: hidden;
  clip-path: inset(50%);
}
svg {
  position: absolute;
  width: 100%;
  top: -0.01em;
  left: 0;
  overflow: visible;
}
@media (max-width: 800px) {
  .signature {
    display: block;
    margin: 0.08em auto 0;
    font-size: min(15vw, 76px);
  }
}
@media (prefers-reduced-motion: no-preference) {
  .flourish {
    stroke-dasharray: 1;
    animation: draw 0.85s 0.4s ease-out both;
  }
  @keyframes draw {
    from {
      stroke-dashoffset: 1;
    }
    to {
      stroke-dashoffset: 0;
    }
  }
}
</style>
