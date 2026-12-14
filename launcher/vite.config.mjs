import { defineConfig } from 'vite'

// Keep the PC entry and the native Mac window in the same launcher build.
export default defineConfig({
  build: { rollupOptions: { input: ['index.html', 'mac.html'] } },
})
