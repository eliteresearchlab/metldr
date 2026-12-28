// The word popup: a double-clicked word looked up in an extension frame over the page. The frame
// draws it (Rust and Rune, under the extension's policy on every site) and pulls its job through
// the extension; this script reads the selection, places the frame and closes it.

const WHITESPACE_REGEX = /\s/
const VALID_WORD_REGEX = /^[\p{L}\p{M}'-]+$/u
const SENTENCE_END_REGEX = /[.!?\n]/
const EDITABLE_TAGS = ['input', 'textarea', 'select']
// The frame's room around the card for its shadow, as the frame draws it (metldr-inpage MARGIN).
const MARGIN = 16
// A double-click waits this long before showing, so a triple-click selection is not a lookup.
const SETTLE_MS = 250
// A hidden frame keeps its wasm instance and GPU device; one unused this long is removed.
const IDLE_MS = 60_000

interface ContextData {
  fullSentence: string
  documentLang: string
}

interface Job {
  selection: number
  word: string
  answer?: unknown
}

export class WordFrame {
  private frame: HTMLIFrameElement | null = null
  private job: Job | null = null
  private selection = 0
  private anchor: Range | null = null
  private size: [number, number] = [352, 160]
  private shown = false
  private pending: ReturnType<typeof setTimeout> | null = null
  private idle: ReturnType<typeof setTimeout> | null = null
  private lastDoubleClick = 0
  private listening: AbortController | null = null
  private readonly answerPull = (message: { type?: string; frame?: string }, _sender: unknown, respond: (job: Job | null) => void): boolean => {
    if (message?.type !== 'INPAGE_PULL' || message.frame !== 'word') return false
    respond(this.job)
    return false
  }

  constructor() {
    document.addEventListener('dblclick', this.handleTextSelection)
  }

  // A third click can cancel the lookup while its frame starts.
  private listen(): void {
    if (this.listening) return
    this.listening = new AbortController()
    const { signal } = this.listening
    document.addEventListener('click', event => {
      if (Date.now() - this.lastDoubleClick < 300 && this.pending) this.cancelPending()
      else if (this.shown && event.target !== this.frame) this.hide()
    }, { signal })
    document.addEventListener('keydown', event => {
      if (event.key !== 'Escape') return
      this.cancelPending()
      if (this.shown) this.hide()
    }, { signal })
    window.addEventListener('scroll', () => this.place(), { passive: true, capture: true, signal })
    window.addEventListener('resize', () => this.place(), { signal })
    // The frame asks the extension for its job, and the extension asks this script.
    chrome.runtime.onMessage.addListener(this.answerPull)
  }

  private stopListening(): void {
    if (!this.listening) return
    this.listening.abort()
    this.listening = null
    chrome.runtime.onMessage.removeListener(this.answerPull)
  }

  // The extension was updated and its new script took over this tab: this one stops listening
  // and takes its frame away.
  retire(): void {
    document.removeEventListener('dblclick', this.handleTextSelection)
    this.cancelPending()
    this.stopListening()
    if (this.idle) clearTimeout(this.idle)
    this.removeFrame()
  }

  private cancelPending(): void {
    if (!this.pending) return
    clearTimeout(this.pending)
    this.pending = null
    this.stopListening()
    // Its frame has nothing to show; a hidden one would hold its memory until the page closes.
    this.removeFrame()
  }

  private readonly handleTextSelection = (event: MouseEvent): void => {
    if (!event.isTrusted) return
    this.lastDoubleClick = Date.now()
    this.cancelPending()
    const target = event.target as HTMLElement
    for (let node: HTMLElement | null = target; node; node = node.parentElement) {
      if (node.isContentEditable || EDITABLE_TAGS.includes(node.tagName?.toLowerCase())) return
    }
    const selection = window.getSelection()
    const word = selection?.toString().trim() || ''
    if (!word || WHITESPACE_REGEX.test(word) || word.length > 30 || word.length < 2 || !VALID_WORD_REGEX.test(word)) {
      return
    }
    if (!selection || selection.rangeCount === 0) return
    const range = selection.getRangeAt(0)
    const text = range.commonAncestorContainer.textContent || ''
    const offset = range.startOffset
    let start = 0
    for (let i = offset; i > 0; i--) {
      if (SENTENCE_END_REGEX.test(text[i])) { start = i + 1; break }
    }
    let end = text.length
    for (let i = offset + word.length; i < text.length; i++) {
      if (SENTENCE_END_REGEX.test(text[i])) { end = i + 1; break }
    }
    const context: ContextData = {
      fullSentence: text.substring(start, end).trim(),
      // Only the first two letters and a possible subtag boundary matter.
      documentLang: document.documentElement.lang?.slice(0, 3).toWellFormed() ?? ''
    }
    const anchor = range.cloneRange()
    this.listen()
    const enabled = chrome.storage.local.get('wordPopupEnabled').then(settings => settings.wordPopupEnabled !== false, () => false)
    const pending = this.pending = setTimeout(async () => {
      const on = await enabled
      if (this.pending !== pending) return
      this.pending = null
      if (on) this.show(word, context, anchor)
      else this.stopListening()
    }, SETTLE_MS)
    // With lookups on, the frame starts while the double-click settles; it gets the job only
    // once it has.
    void enabled.then(on => { if (on && this.pending === pending) this.ensureFrame() })
  }

  // A hidden frame can shrink back to its loading size and only reports changes.
  private readonly onFrameMessage = (event: MessageEvent): void => {
    // The browser sets the origin, so a page script cannot pass for the frame.
    if (!event.source || event.source !== this.frame?.contentWindow
      || event.origin !== `chrome-extension://${chrome.runtime.id}` || event.data?.metldr !== 'word') return
    if (Array.isArray(event.data.size)) {
      this.size = [Number(event.data.size[0]) || this.size[0], Number(event.data.size[1]) || this.size[1]]
      this.place()
    }
    if (event.data.close && this.job && event.data.selection === this.job.selection) this.hide()
  }

  private removeFrame(): void {
    this.job = null
    this.anchor = null
    this.shown = false
    window.removeEventListener('message', this.onFrameMessage)
    this.frame?.remove()
    this.frame = null
  }

  private ensureFrame(): HTMLIFrameElement {
    if (this.idle) clearTimeout(this.idle)
    this.idle = null
    if (this.frame?.isConnected) return this.frame
    const frame = document.createElement('iframe')
    frame.setAttribute('aria-label', 'metldr word lookup')
    frame.style.cssText = `position:fixed;top:0;left:0;width:${this.size[0]}px;height:${this.size[1]}px;`
      + 'border:0;margin:0;padding:0;background:transparent;color-scheme:normal;z-index:2147483646;visibility:hidden'
    frame.setAttribute('allowtransparency', 'true')
    frame.src = chrome.runtime.getURL('inpage/word.html')
    document.documentElement.appendChild(frame)
    this.frame = frame
    window.addEventListener('message', this.onFrameMessage)
    return frame
  }

  private async show(word: string, context: ContextData, anchor: Range): Promise<void> {
    const job: Job = { selection: ++this.selection, word }
    this.job = job
    this.anchor = anchor
    const frame = this.ensureFrame()
    // A frame that already ran pulls the new job; a new one pulls it as it starts.
    frame.contentWindow?.postMessage({ metldr: 'next' }, '*')
    this.shown = true
    this.place()
    frame.style.visibility = 'visible'
    // The frame can reload during graphics startup. The selection owns one request across reloads.
    const answer = await chrome.runtime.sendMessage({ type: 'WORD_LOOKUP', word, context }).catch(() => null)
    if (this.job !== job) return
    job.answer = answer ?? {}
    frame.contentWindow?.postMessage({ metldr: 'next' }, '*')
  }

  private hide(): void {
    if (!this.pending) this.stopListening()
    this.shown = false
    this.job = null
    this.anchor = null
    if (!this.frame) return
    this.frame.style.visibility = 'hidden'
    // The next word must not open on this one's card.
    this.frame.contentWindow?.postMessage({ metldr: 'hide' }, '*')
    if (this.idle) clearTimeout(this.idle)
    this.idle = setTimeout(() => {
      this.idle = null
      if (this.shown || this.pending) return
      this.removeFrame()
    }, IDLE_MS)
  }

  // Below the word, centred on it, inside the viewport; above it when there is no room below.
  private place(): void {
    if (!this.shown || !this.frame || !this.anchor) return
    const word = this.anchor.getBoundingClientRect()
    const [width, height] = this.size
    let x = word.left + word.width / 2 - width / 2
    let y = word.bottom + 12 - MARGIN
    x = Math.min(Math.max(x, 10 - MARGIN), window.innerWidth - width + MARGIN - 10)
    if (y + height - MARGIN > window.innerHeight - 10) y = word.top - height + MARGIN - 8
    y = Math.max(y, 10 - MARGIN)
    Object.assign(this.frame.style, { left: `${x}px`, top: `${y}px`, width: `${width}px`, height: `${height}px` })
  }
}
