// Gmail read from its page: the open thread's id from the address, and the thread's text for
// when InboxSDK has not loaded yet.

// Navigation and reply clicks need the same route immediately, without waking the worker.
import route from '../../crates/metldr-core/src/email/gmail.json'

const threadInHash = new RegExp(route.hash)

export function threadFromUrl(): string | null {
  const thread = location.hash.match(threadInHash)?.[1]
  if (thread) return thread
  const params = new URL(location.href).searchParams
  for (const key of route.query) {
    const value = params.get(key)
    if (value !== null) return value
  }
  return null
}

export function emailFromDom(thread: string) {
  const subject = document.querySelector('h2[data-thread-perm-id], .hP, [role="heading"][data-thread-perm-id]')
  const sender = document.querySelector('.gD, [email], .go')
  const bodies = Array.from(document.querySelectorAll('.a3s.aiL, .ii.gt, [data-message-id] .a3s'))
  return {
    thread,
    subject: subject?.textContent,
    address: sender?.getAttribute('email'),
    from: sender?.textContent,
    bodies: bodies.map(el => el.textContent),
  }
}
