import type { ComposeView, InboxSDK } from '@inboxsdk/core'
import { threadFromUrl } from './gmailDom'

// Gmail reply suggestions: a button in each reply opens an extension frame (Rust and Rune) beside
// it. The frame asks the extension for the thread's replies; this script places the frame, tells
// it the thread, and puts the reply the reader picks into the reply as plain text.

// The frame's room around the card for its shadow, as the frame draws it (inpage.rs MARGIN).
const MARGIN = 16

export class ReplyFrame {
  private frame: HTMLIFrameElement | null = null
  private compose: ComposeView | null = null
  private thread: string | null = null
  private route: string | null = null
  private opening = 0
  private size: [number, number] = [384, 168]
  private listening: AbortController | null = null

  init(sdk: InboxSDK, signal: AbortSignal): void {
    const detach = sdk.Compose.registerComposeViewHandler(view => this.attach(view, signal))
    signal.addEventListener('abort', () => {
      detach()
      this.frame?.remove()
      this.frame = null
    })
    // Only size and dismissal cross the page. Insertions come through the extension.
    window.addEventListener('message', event => {
      const fromFrame = event.source && event.source === this.frame?.contentWindow
        && event.origin === `chrome-extension://${chrome.runtime.id}` && event.data?.metldr === 'replies'
      if (!fromFrame) return
      if (Array.isArray(event.data.size)) {
        this.size = [Number(event.data.size[0]) || this.size[0], Number(event.data.size[1]) || this.size[1]]
        this.place()
      }
      if (event.data.opening !== this.opening || !this.current()) return
      if (event.data.close) this.hide()
    }, { signal })
  }

  job() {
    return this.current() ? { thread: this.thread, opening: this.opening } : null
  }

  // A reply in a thread gets the button; a new email has no thread to answer.
  private attach(view: ComposeView, signal: AbortSignal): void {
    if (signal.aborted) return
    const route = threadFromUrl()
    const thread = route ?? view.getThreadID()
    if (!thread) return
    view.addButton({
      title: 'Reply suggestions',
      iconUrl: chrome.runtime.getURL('assets/logo/metldr-mark-small.svg'),
      orderHint: 100,
      onClick: () => { if (!signal.aborted) this.toggle(view, thread, route) }
    })
    view.on('destroy', () => { if (!signal.aborted && this.compose === view) this.hide() })
  }

  // A posted action can arrive after Gmail has switched the thread or opened a different reply.
  private current(): boolean {
    return !!this.frame?.isConnected && !!this.compose && !this.compose.destroyed && threadFromUrl() === this.route
      && (this.route ?? this.compose.getThreadID()) === this.thread
  }

  private toggle(view: ComposeView, thread: string, route: string | null): void {
    if (view.destroyed || route !== threadFromUrl()) return
    if (this.compose === view) return this.hide()
    if (!this.listening) {
      this.listening = new AbortController()
      const { signal } = this.listening
      window.addEventListener('resize', () => this.place(), { signal })
      window.addEventListener('scroll', () => this.place(), { passive: true, capture: true, signal })
      document.addEventListener('keydown', event => { if (event.key === 'Escape') this.hide() }, { signal })
    }
    this.opening++
    this.route = route
    this.compose = view
    this.thread = thread
    const frame = this.ensureFrame()
    // A frame that already ran pulls the new thread; a new one pulls it as it starts.
    frame.contentWindow?.postMessage({ metldr: 'next' }, '*')
    this.place()
    frame.style.visibility = 'visible'
  }

  private ensureFrame(): HTMLIFrameElement {
    if (this.frame?.isConnected) return this.frame
    const frame = document.createElement('iframe')
    frame.setAttribute('aria-label', 'metldr reply suggestions')
    frame.style.cssText = `position:fixed;top:0;left:0;width:${this.size[0]}px;height:${this.size[1]}px;`
      + 'border:0;margin:0;padding:0;background:transparent;color-scheme:normal;z-index:2147483646;visibility:hidden'
    frame.src = chrome.runtime.getURL('inpage/replies.html')
    document.documentElement.appendChild(frame)
    this.frame = frame
    return frame
  }

  hide(): void {
    this.listening?.abort()
    this.listening = null
    this.compose = null
    this.thread = null
    this.route = null
    if (this.frame) this.frame.style.visibility = 'hidden'
  }

  // Plain text at the cursor: the reply never carries markup, and the quoted thread stays.
  insert(thread: string, opening: number, text: string): boolean {
    if (!this.compose || opening !== this.opening || thread !== this.thread
      || typeof text !== 'string' || !text || !this.current()) return false
    try {
      this.compose.insertTextIntoBodyAtCursor(text)
      this.hide()
      return true
    } catch {
      return false
    }
  }

  // Above the reply, at its right edge, inside the viewport.
  private place(): void {
    if (!this.compose || !this.frame) return
    const { right, top } = this.compose.getElement().getBoundingClientRect()
    const [width, height] = this.size
    const x = Math.max(0, Math.min(right - width + MARGIN, window.innerWidth - width))
    const y = Math.max(0, Math.min(top - height + MARGIN - 8, window.innerHeight - height))
    Object.assign(this.frame.style, { left: `${x}px`, top: `${y}px`, width: `${width}px`, height: `${height}px` })
  }
}

export const replyFrame = new ReplyFrame()
