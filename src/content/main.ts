import { whileAccepted } from '../content-ui/accepted'
import { WordFrame } from '../content-ui/WordFrame'
import { showPdfTools } from '../content-ui/PdfFrame'

// The content script of every page but Gmail's, which has its own (gmail.ts): the word popup's
// frame, and the PDF tools over a PDF tab.

whileAccepted(signal => {
  if (document.contentType === 'application/pdf') {
    signal.addEventListener('abort', showPdfTools())
  } else {
    const words = new WordFrame()
    signal.addEventListener('abort', () => words.retire())
  }
})
