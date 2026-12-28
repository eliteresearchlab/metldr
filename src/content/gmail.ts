import * as InboxSDK from '@inboxsdk/core'
import { INBOXSDK_APP_ID } from '../config/secrets'
import { emailExtractor } from '../content-ui/EmailExtractor'
import { emailFromDom, threadFromUrl } from '../content-ui/gmailDom'
import { onceAccepted } from '../content-ui/accepted'

// Gmail's content script: InboxSDK, and the frames for thread summaries and reply suggestions.
// Only Gmail loads it, so no other page carries InboxSDK.

// InboxSDK's own reporting stays off; the build takes its senders out as well (vite.config.ts).
void onceAccepted(() => {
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
  })
  chrome.runtime.onMessage.addListener((msg, _sender, respond) => {
    if (msg?.type === 'INPAGE_PULL' && msg.frame === 'summary') {
      respond(emailExtractor.lastRead(threadFromUrl()))
    } else if (msg?.type === 'GET_EMAIL_CONTENT' && typeof msg.emailId === 'string' && msg.emailId) {
      const current = threadFromUrl()
      const id = msg.emailId
      if (current && current !== id) respond(null)
      else if (startup === id && current === id) respond(emailFromDom(id))
      else respond(emailExtractor.lastRead(id))
    }
    return false
  })
  InboxSDK.load(2, INBOXSDK_APP_ID, { globalErrorLogging: false, eventTracking: false })
    .then(sdk => {
      startup = null
      emailExtractor.init(sdk)
    })
    .catch(err => console.error('metldr: gmail setup failed:', err))
})
