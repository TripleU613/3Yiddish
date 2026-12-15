import { cloudflare } from "@cloudflare/vite-plugin";
export default {
  publicDir: "../web/dist",
  plugins: [cloudflare()],
};
