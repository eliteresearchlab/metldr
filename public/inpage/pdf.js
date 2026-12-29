// The PDF tools' frame over a PDF tab. The extension names the tab's PDF, never the page around
// the frame; this page reads it, has the extension summarize its text, and tells the page only
// the size the tools need.
import { startFrame } from './frame.js'
import { pdf_phase, start_pdf } from '/chat/rune/metldr_panel.js'
import { readPdf, readPdfAt } from './read-pdf.js'

const post = message => parent.postMessage({ metldr: 'pdf', ...message }, '*')
const phase = report => pdf_phase(JSON.stringify(report))
const failed = error => phase({ phase: 'failed', error })
const SCANNED = 'This PDF has no text to read. Scanned pages need text recognition, which is not available yet.'
let tab = null

// Only a PDF read at the tab's address belongs in the page cache.
async function summarize(text, picked) {
  if (!text) return failed(SCANNED)
  phase({ phase: 'summarizing' })
  const request = {
    type: 'SUMMARIZE_PAGE', trigger: 'manual',
    source: { url: tab.url, documentId: tab.documentId, picked },
    page: { content: text, contentType: 'application/pdf' }
  }
  const reply = await chrome.runtime.sendMessage(request).catch(error => ({ error: error.message }))
  const bullets = reply?.success ? reply.summary?.bullets ?? [] : []
  if (bullets.length) return phase({ phase: 'summary', bullets, quick: reply.summary?.quick === true })
  failed(reply?.error || (reply?.skip ? 'This PDF has too little text to summarize.' : 'The summary failed.'))
}

async function run(read, picked = false) {
  phase({ phase: 'reading' })
  try {
    await summarize(await read(), picked)
  } catch (error) {
    failed(error?.message || 'This PDF could not be read.')
  }
}

// A PDF on this computer is the reader's to hand over: only a file they choose can be read.
const picker = document.createElement('input')
Object.assign(picker, { type: 'file', accept: 'application/pdf,.pdf', hidden: true })
picker.addEventListener('change', () => {
  const file = picker.files[0]
  picker.value = ''
  if (file) run(() => readPdf(file), true)
})
document.body.append(picker)

const actions = {
  async summarize() {
    tab = await pulled
    if (!tab?.url) return
    if (tab.readAtUrl === true) run(() => readPdfAt(tab.url))
    else phase({ phase: 'choose' })
  },
  choose: () => picker.click(),
  async chat() {
    const reply = await chrome.runtime.sendMessage({ type: 'OPEN_SIDE_PANEL' }).catch(() => null)
    if (reply?.success === false) failed(reply.error || 'The chat could not open.')
  }
}

const pulled = chrome.runtime.sendMessage({ type: 'INPAGE_PULL' }).catch(() => null)
const sized = (width, height) => post({ size: [width, height] })
await startFrame(start_pdf, sized, name => actions[name]?.())
