import * as InboxSDK from '@inboxsdk/core'
import { INBOXSDK_APP_ID } from '../config/secrets'
import { emailExtractor } from '../content-ui/EmailExtractor'
import { replyFrame } from '../content-ui/ReplyFrame'
import { emailFromDom, threadFromUrl } from '../content-ui/gmailDom'
import { whileAccepted } from '../content-ui/accepted'

// Gmail's content script: InboxSDK, and the frames for thread summaries and reply suggestions.
// Only Gmail loads it, so no other page carries InboxSDK.

// InboxSDK's own reporting stays off; the build takes its senders out as well (vite.config.ts).
whileAccepted(signal => {
  // Gmail can change the URL before replacing the old thread's DOM. Only the initial
  // thread can use the page fallback, and only until InboxSDK takes over.
  let route = threadFromUrl()
  let startup = route
  // History.replaceState can switch threads without firing hashchange or notifying InboxSDK yet.
  const navigation = (window as typeof window & { navigation: EventTarget }).navigation
  navigation.addEventListener('currententrychange', () => {
    const next = threadFromUrl()
    if (route === next) return
    route = next
    startup = null
    emailExtractor.close()
  }, { signal })
  const onMessage: Parameters<typeof chrome.runtime.onMessage.addListener>[0] = (msg, sender, respond) => {
    if (msg?.type === 'INSERT_REPLY') {
      if (sender.id !== chrome.runtime.id || sender.tab || signal.aborted) return false
      respond(replyFrame.insert(msg.emailId, msg.opening, msg.body))
    } else if (msg?.type === 'INPAGE_PULL' && msg.frame === 'replies') {
      respond(replyFrame.job())
    } else if (msg?.type === 'INPAGE_PULL' && msg.frame === 'summary') {
      respond(emailExtractor.lastRead(threadFromUrl()))
    } else if (msg?.type === 'GET_EMAIL_CONTENT' && typeof msg.emailId === 'string' && msg.emailId) {
      const current = threadFromUrl()
      const id = msg.emailId
      if (current && current !== id) respond(null)
      else if (msg.readPage === true && startup === id && current === id) respond(emailFromDom(id))
      else respond(emailExtractor.lastRead(id))
    }
    return false
  }
  chrome.runtime.onMessage.addListener(onMessage)
  signal.addEventListener('abort', () => {
    emailExtractor.close()
    if (chrome.runtime?.id) chrome.runtime.onMessage.removeListener(onMessage)
  })
  InboxSDK.load(2, INBOXSDK_APP_ID, { globalErrorLogging: false, eventTracking: false })
    .then(sdk => {
      if (signal.aborted) return sdk.destroy()
      startup = null
      signal.addEventListener('abort', () => sdk.destroy())
      emailExtractor.init(sdk, signal)
    })
    .catch(err => console.error('metldr: gmail setup failed:', err))
})
