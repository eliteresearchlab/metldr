// The compiled PDFium, kept so only the first PDF waits for it. It holds no file data.
let reader

// The chat and PDF tools transfer each file to its own worker. Ending the worker frees
// PDFium's memory. The file never crosses to the extension's service worker.
export async function readPdf(bytes) {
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
      worker.postMessage({ bytes, reader }, [bytes.buffer])
    })
  } finally {
    worker.terminate()
  }
}

// The PDF at `url`, fetched with the reader's cookies for the site so a signed-in PDF reads too.
export async function readPdfAt(url) {
  const response = await fetch(url, { credentials: 'include' })
  if (!response.ok) throw new Error(`The PDF could not be downloaded (${response.status}).`)
  return readPdf(new Uint8Array(await response.arrayBuffer()))
}
