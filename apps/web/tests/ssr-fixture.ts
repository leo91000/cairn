import vue from '@vitejs/plugin-vue'
import { createServer } from 'vite'

export function createSsrServer() {
  return createServer({
    configFile: false,
    plugins: [vue()],
    // SSR tests need neither client dependency discovery nor prebundling.
    optimizeDeps: { noDiscovery: true },
    server: { middlewareMode: true, watch: null },
    appType: 'custom',
  })
}
