// Gmail read from its page: the open thread's id from the address, and the thread's text for
// when InboxSDK has not loaded yet.

const threadInHash = /#[^/]+\/(?:[^/]+\/)?([A-Za-z0-9_-]{16,})$/

export function threadFromUrl(): string | null {
  const params = new URL(location.href).searchParams
  return location.hash.match(threadInHash)?.[1] ?? params.get('msgid') ?? params.get('tid')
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
