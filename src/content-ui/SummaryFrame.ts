// The Gmail summary frame asks the extension for its thread. This script places the frame
// after the header and keeps it hidden until it has a summary or an offer to show.

export class SummaryFrame {
  private frame: HTMLIFrameElement | null = null

  init(signal: AbortSignal): void {
    // Only this frame is heard, and only for its height.
    window.addEventListener('message', event => {
      const frame = this.frame
      const fromFrame = frame !== null && event.source === frame.contentWindow
        && event.origin === `chrome-extension://${chrome.runtime.id}` && event.data?.metldr === 'summary'
      if (!fromFrame || !Number.isFinite(event.data.height)) return
      frame.style.display = event.data.height > 0 ? 'block' : 'none'
      frame.style.height = `${Math.ceil(event.data.height)}px`
    }, { signal })
  }

  remove(): void {
    this.frame?.remove()
    this.frame = null
  }

  // The same thread can refresh its card without loading the renderer again.
  show(header: Element): void {
    if (this.frame?.isConnected && this.frame.previousElementSibling === header) {
      this.frame.contentWindow?.postMessage({ metldr: 'next' }, '*')
      return
    }
    this.frame?.remove()
    const frame = document.createElement('iframe')
    frame.setAttribute('aria-label', 'metldr email summary')
    frame.style.cssText = 'display:none;width:100%;height:0;border:0;margin:0;padding:0;background:transparent;color-scheme:normal'
    frame.src = chrome.runtime.getURL('inpage/summary.html')
    header.insertAdjacentElement('afterend', frame)
    this.frame = frame
  }
}

export const summaryFrame = new SummaryFrame()
