// The compiled PDFium, kept so only the first PDF waits for it. It holds no file data.
let reader

// Share a selected File or transfer a tab's response stream. Only the dedicated
// worker needs the complete input in memory, and it ends after one document.
export async function readPdf(source) {
  const worker = new Worker(new URL('./read-pdf-worker.js', import.meta.url), { type: 'module' })
  try {
    return await new Promise((resolve, reject) => {
      const failed = () => reject(new Error('This PDF could not be read.'))
      worker.onerror = worker.onmessageerror = failed
      worker.onmessage = ({ data }) => {
        if (data instanceof WebAssembly.Module) reader = data
        else if (typeof data === 'string') resolve(data)
        else reject(new Error(data.error))
      }
      worker.postMessage({ source, reader }, source instanceof Blob ? [] : [source])
    })
  } finally {
    worker.terminate()
  }
}

// The PDF at `url`, fetched with the reader's cookies for the site so a signed-in PDF reads too.
export async function readPdfAt(url) {
  const controller = new AbortController()
  try {
    const response = await fetch(url, { credentials: 'include', signal: controller.signal })
    if (!response.ok || !response.body) throw new Error(`The PDF could not be downloaded (${response.status}).`)
    return await readPdf(response.body)
  } finally {
    controller.abort()
  }
}
