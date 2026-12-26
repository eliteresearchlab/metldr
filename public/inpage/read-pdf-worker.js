import init, { pdf_read } from '/chat/pdf/metldr_pdf.js'

self.onmessage = async ({ data: { bytes, reader } }) => {
  try {
    if (!reader) {
      reader = await WebAssembly.compileStreaming(fetch('/chat/pdf/metldr_pdf_bg.wasm'))
      self.postMessage(reader)
    }
    await init({ module_or_path: reader })
    self.postMessage(await pdf_read(bytes, 2000))
  } catch (error) {
    self.postMessage({ error: error.message })
  }
}
