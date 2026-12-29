import type { Contact, InboxSDK, MessageView, ThreadView } from '@inboxsdk/core'
import { summaryFrame } from './SummaryFrame'
import { replyFrame } from './ReplyFrame'
import { threadFromUrl } from './gmailDom'

// The open Gmail thread, read through InboxSDK: its messages as text and the headers the
// extension's email prompts use. The thread's summary frame is placed after its last message.

// The last message's header, else the thread's header: where the summary goes.
function lastHeader(): Element | null {
  const main = document.querySelector('div[role="main"]')
  if (!main) return null
  const messages = main.querySelectorAll('[data-message-id], .gs, .adn')
  const last = messages[messages.length - 1]
  if (last) return last.querySelector('.gH, .gE, .iw') ?? last
  return main.querySelector('.gH, .gE, [data-thread-perm-id]') ?? main
}

const pause = (ms: number) => new Promise(resolve => setTimeout(resolve, ms))

const visible = (element: HTMLElement): boolean => {
  const style = getComputedStyle(element)
  return style.display !== 'none' && style.visibility !== 'hidden' && style.opacity !== '0'
    && element.offsetWidth > 0 && element.offsetHeight > 0
}

const all = (selector: string): HTMLElement[] => Array.from(document.querySelectorAll<HTMLElement>(selector))

// Clicks each element `gap` ms apart; how many it clicked.
const clickEach = async (signal: AbortSignal, elements: HTMLElement[], gap: number): Promise<number> => {
  for (const element of elements) {
    signal.throwIfAborted()
    element.click()
    await pause(gap)
  }
  return elements.length
}

type Loads = Map<MessageView, Promise<unknown>>

// Clicks each message open, the next as soon as fewer than four are loading. While four or more
// are, the pace is one click every 50 ms from the start, so a slow connection is not flooded.
const openEach = async (signal: AbortSignal, messages: MessageView[], loads: Loads): Promise<number> => {
  const start = performance.now()
  const loading = new Set<Promise<unknown>>()
  let clicks = 0
  const due = () => pause(Math.max(50, start + clicks * 50 - performance.now()))
  for (const message of messages) {
    if (loading.size >= 4) await Promise.race([...loading, due()])
    signal.throwIfAborted()
    const element = message.getElement()
    if (!element || message.isLoaded()) continue
    ;(element.querySelector<HTMLElement>('.gE, .gs, [data-legacy-message-id]') ?? element).click()
    clicks++
    const load: Promise<unknown> = loads.get(message)!.then(() => loading.delete(load))
    loading.add(load)
  }
  await Promise.race([Promise.all(loading), due()])
  return clicks
}

// The ways Gmail shows collapsed messages, each clicked open in turn.
const openers: ((signal: AbortSignal, unloaded: MessageView[], loads: Loads) => Promise<number>)[] = [
  openEach,
  signal => clickEach(signal, all('[data-tooltip="Expand all"], [aria-label*="Expand"]').filter(visible).slice(0, 1), 150),
  signal => clickEach(signal, all('.kx, .kQ').filter(visible), 80),
  signal => clickEach(signal, all('.h7[role="listitem"][aria-expanded="false"]').filter(visible), 50),
  signal => clickEach(signal, all('[data-legacy-message-id]').filter(el => el.clientHeight < 100 && visible(el)), 50),
  signal => clickEach(signal, all('.adn.ads').filter(el => !el.querySelector('.a3s') && visible(el)), 50),
]

// Opens the thread's collapsed messages and waits up to `timeoutMs` for them to load.
async function openAll(messages: MessageView[], signal: AbortSignal, timeoutMs = 10000): Promise<void> {
  const unloaded = () => {
    signal.throwIfAborted()
    return messages.filter(m => !m.isLoaded())
  }
  const waiting = unloaded()
  if (waiting.length === 0) return
  const loads: Loads = new Map(waiting.map(m => [m, new Promise<void>(resolve => m.once('load', () => resolve()))]))
  const loaded = Promise.all(loads.values())
  let before = -1
  for (let pass = 0; pass < 5; pass++) {
    const left = unloaded()
    if (left.length === 0 || left.length === before) break
    before = left.length
    for (const open of openers) {
      // A message opened by an earlier way is clicked no more, so it is not closed again.
      const clicked = await open(signal, unloaded(), loads).catch(() => 0)
      if (clicked > 0) await Promise.race([loaded, pause(100)])
      if (unloaded().length === 0) break
    }
    if (unloaded().length > 0) await Promise.race([loaded, pause(150)])
  }
  if (unloaded().length > 0) await Promise.race([loaded, pause(timeoutMs)])
  signal.throwIfAborted()
  // Opening messages moves the thread, so the newest message is brought back into view.
  const smooth = !matchMedia('(prefers-reduced-motion: reduce)').matches
  lastHeader()?.scrollIntoView({ behavior: smooth ? 'smooth' : 'auto', block: 'start' })
}

const recipients = (m: MessageView, signal: AbortSignal) =>
  Promise.resolve()
    .then(() => signal.aborted ? [] : m.getRecipientsFull())
    .catch(() => signal.aborted ? [] : m.getRecipientEmailAddresses())
    .catch(() => [])

// A message can disappear while Gmail draws it. Keep each field that was already read.
function fields(message: MessageView) {
  let from: Contact | undefined, date: string | undefined, body: string | undefined
  try {
    from = message.getSender()
    date = message.getDateString()
    body = message.getBodyElement()?.innerText
  } catch { /* a message Gmail has not drawn */ }
  return { from, date, body }
}

async function read(view: ThreadView, thread: string, signal: AbortSignal) {
  const messages = view.getMessageViewsAll()
  if (messages.length === 0) return null
  await openAll(messages, signal)
  signal.throwIfAborted()
  const loaded = messages.filter(m => m.isLoaded())
  if (!loaded.length || view.destroyed) return null
  // Recipient lists may need a request each, so they are asked for together.
  const to = await Promise.all(loaded.map(m => recipients(m, signal)))
  signal.throwIfAborted()
  return {
    thread,
    subject: view.getSubject(),
    count: messages.length,
    messages: loaded.map((m, i) => ({ ...fields(m), to: to[i] })),
  }
}

export class EmailExtractor {
  private last: Awaited<ReturnType<typeof read>> = null
  private active: AbortController | null = null

  // The URL can change before InboxSDK announces the new view.
  lastRead(id: string | null) {
    return id && this.last?.thread !== id ? null : this.last
  }

  init(sdk: InboxSDK, signal: AbortSignal): void {
    const detach = sdk.Conversations.registerThreadViewHandler(view => {
      if (!signal.aborted) void this.open(view, signal)
    })
    signal.addEventListener('abort', detach)
    summaryFrame.init(signal)
    replyFrame.init(sdk, signal)
  }

  close(): void {
    this.active?.abort()
    this.active = null
    this.last = null
    replyFrame.hide()
    summaryFrame.remove()
  }

  // A thread opened later takes over, so only the newest thread places its summary.
  private async open(view: ThreadView, consent: AbortSignal): Promise<void> {
    this.active?.abort()
    this.active = new AbortController()
    const signal = AbortSignal.any([consent, this.active.signal])
    // Gmail can reuse a header across threads. Retire the old card and its pending work
    // before waiting for the next thread's messages, even when the header stays connected.
    const current = threadFromUrl()
    if (!current || current !== this.last?.thread) summaryFrame.remove()
    this.last = null
    view.once('destroy', () => {
      if (!signal.aborted) this.close()
    })
    const thread = current ?? await view.getThreadIDAsync().catch(() => null)
    if (!thread || signal.aborted) return
    const email = await read(view, thread, signal).catch(() => null)
    if (!email || signal.aborted) return
    this.last = email
    const header = lastHeader() ?? (await pause(200), !signal.aborted && lastHeader())
    if (header && !signal.aborted) summaryFrame.show(header)
  }
}

export const emailExtractor = new EmailExtractor()
