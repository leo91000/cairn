import { createReadStream, readdirSync, readFileSync } from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import tailwindcss from '@tailwindcss/vite'
import vue from '@vitejs/plugin-vue'
import { defineConfig } from 'vite'
import { webBuildId } from './build-id'

const pdfRoot = path.dirname(fileURLToPath(import.meta.resolve('pdfjs-dist/package.json')))
const buildId = webBuildId(fileURLToPath(new URL('../..', import.meta.url)))
const pdfVersion = JSON.parse(readFileSync(path.join(pdfRoot, 'package.json'), 'utf8')).version
const pdfAssets = ['cmaps', 'standard_fonts', 'wasm'].flatMap(directory => readdirSync(path.join(pdfRoot, directory)).map(name => ({ source: path.join(pdfRoot, directory, name), target: `pdfjs/${pdfVersion}/${directory}/${name}` })))

export default defineConfig({
  root: fileURLToPath(new URL('.', import.meta.url)),
  define: {
    __CAIRN_WEB_BUILD_ID__: JSON.stringify(buildId),
  },
  plugins: [vue(), tailwindcss(), {
    name: 'local-pdf-assets',
    generateBundle() {
      this.emitFile({ type: 'asset', fileName: 'web-build.json', source: JSON.stringify({ buildId }) })
      for (const asset of pdfAssets)
        this.emitFile({ type: 'asset', fileName: asset.target, source: readFileSync(asset.source) })
    },
    configureServer(server) {
      server.middlewares.use((request, response, next) => {
        const asset = pdfAssets.find(asset => `/${asset.target}` === request.url)
        if (!asset)
          return next()
        response.setHeader('Content-Type', asset.target.endsWith('.wasm') ? 'application/wasm' : 'application/octet-stream')
        createReadStream(asset.source).pipe(response)
      })
    },
  }],
  server: {
    port: 5178,
    proxy: {
      '/api': { target: 'http://127.0.0.1:4311', ws: true },
      '/oauth': 'http://127.0.0.1:4311',
    },
  },
  build: {
    outDir: fileURLToPath(new URL('../../dist', import.meta.url)),
    emptyOutDir: true,
    chunkSizeWarningLimit: 400,
    // Vite marks a stylesheet as seen before the request succeeds. Deliver
    // styles with the shell so a failed idle import cannot leave other
    // routes without shared control or graph styles.
    cssCodeSplit: false,
    // WebKit can retain a failed modulepreload across reloads. Let import()
    // fetch its own entry so recovery retries the request. Keep its dependencies
    // and the initial document's preloads parallel.
    modulePreload: {
      resolveDependencies: (entry, deps, { hostType }) => hostType === 'js'
        ? deps.filter(dep => dep !== entry)
        : deps,
    },
    rolldownOptions: {
      input: { default: fileURLToPath(new URL('index.html', import.meta.url)), beacon: fileURLToPath(new URL('beacon.html', import.meta.url)) },
      output: {
        // Both documents enter the same beacon account shell. Keep its initial dependencies
        // together so each document loads one shared bundle; views stay lazy.
        codeSplitting: { groups: [{ name: 'workspace', tags: ['$initial'], minShareCount: 2 }] },
      },
    },
  },
})
