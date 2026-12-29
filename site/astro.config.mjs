import { defineConfig } from "astro/config";

// GitHub Pages serves the project under a subpath until its custom domain is set.
const url = new URL(process.env.SITE_URL || "https://forkyard.ai/");

export default defineConfig({
  site: url.origin,
  base: url.pathname,
  outDir: "../target/site",
  devToolbar: { enabled: false },
});
