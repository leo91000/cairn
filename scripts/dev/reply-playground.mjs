import process from 'node:process'
import tailwindcss from '@tailwindcss/vite'
import vue from '@vitejs/plugin-vue'
import { createServer } from 'vite'

const server = await createServer({
  configFile: false,
  root: process.cwd(),
  plugins: [vue(), tailwindcss()],
  server: { host: '127.0.0.1', port: 5178 },
})
await server.listen()
console.log(`${server.resolvedUrls.local[0]}scripts/fixtures/reply-playground.html`)
