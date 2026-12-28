import init, { pdf_read } from '/chat/pdf/metldr_pdf.js'

self.onmessage = async ({ data: { source, reader } }) => {
  try {
    if (!reader) {
      reader = await WebAssembly.compileStreaming(fetch('/chat/pdf/metldr_pdf_bg.wasm'))
      self.postMessage(reader)
    }
    await init({ module_or_path: reader })
    const file = source instanceof Blob
    self.postMessage(await pdf_read(file ? source.stream() : source, file ? source.size : 0, 2000))
  } catch (error) {
    self.postMessage({ error: error?.message || 'This PDF could not be read.' })
  }
}
