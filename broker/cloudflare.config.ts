import { bindings, defineConfig } from "cf/config";
export default defineConfig({
  worker: {
    name: "three-yiddish-login",
    compatibilityDate: "2026-12-07",
    entrypoint: "./worker.mjs",
    workersDev: false,
    previewUrls: false,
    domains: ["3yiddish.tripleu.org", "yiddish.tripleu.org"],
    assets: {
      htmlHandling: "none",
      notFoundHandling: "none",
      runWorkerFirst: true,
    },
    env: {
      ASSETS: bindings.assets(),
      DB: bindings.d1({ id: "a685e0da-5a88-4ca9-b085-22d9b657aa2c" }),
      R2_EPHEMERAL: bindings.r2({ name: "3yiddish-ephemeral" }),
      R2_CONTRIBUTE: bindings.r2({ name: "3yiddish-contribute" }),
      R2_QUARANTINE: bindings.r2({ name: "3yiddish-quarantine" }),
      R2_MODELS: bindings.r2({ name: "3yiddish-models" }),
      RELAY: bindings.worker({ worker: "3yiddish-contribute" }),
      PRIVATE_ALLOWED_JTECH_USER_IDS: bindings.text("43"),
    },
  },
});
