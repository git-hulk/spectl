import { defineConfig } from 'vite'

const apiOrigin = 'http://127.0.0.1:8787'

export default defineConfig({
  publicDir: '../assets',
  server: {
    host: '127.0.0.1',
    port: 5173,
    strictPort: true,
    cors: false,
    proxy: {
      '/api/': {
        target: apiOrigin,
        changeOrigin: true,
        configure(proxy) {
          // Only translate the local dev page's Origin. Rust still checks the bearer token.
          proxy.on('proxyReq', (outgoing, request) => {
            if (request.headers.origin === 'http://127.0.0.1:5173') {
              outgoing.setHeader('Origin', apiOrigin)
            }
          })
        },
      },
    },
  },
  build: {
    // Rust embeds the original images directly and serves the bundle without caching.
    copyPublicDir: false,
    license: { fileName: 'licenses.txt' },
    rolldownOptions: {
      output: { entryFileNames: 'app.js', assetFileNames: 'app[extname]' },
    },
  },
})
