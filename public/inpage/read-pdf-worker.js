import init, { pdf_read, pdf_view } from '/chat/pdf/metldr_pdf.js'

const maxPages = 2000

self.onmessage = async ({ data }) => {
  try {
    if (Array.isArray(data)) {
      const [number, edge, print, file] = data
      await init()
      return await pdf_view(file.stream(), file.size, maxPages, (count, page) => {
        if (!page) return [number, edge, print]
        return new Promise(resolve => {
          self.onmessage = event => resolve(event.data)
          self.postMessage([count, maxPages, ...page], [page[3].buffer])
        })
      })
    }
    let { source, reader } = data
    if (!reader) {
      reader = await WebAssembly.compileStreaming(fetch('/chat/pdf/metldr_pdf_bg.wasm'))
      self.postMessage(reader)
    }
    await init({ module_or_path: reader })
    const file = source instanceof Blob
    self.postMessage(await pdf_read(file ? source.stream() : source, file ? source.size : 0, maxPages))
  } catch (error) {
    self.postMessage({ error: error?.message || 'This PDF could not be read.' })
  }
}
