import init, { pdf_read } from '/chat/pdf/metldr_pdf.js'

self.onmessage = async ({ data }) => {
  try {
    await init()
    self.postMessage(await pdf_read(data, 2000))
  } catch (error) {
    self.postMessage({ error: error.message })
  }
}
